//! Durable versioned indexes. Each read transaction can reconstruct any committed
//! revision, so snapshots need only retain their revision number.
use crate::{MAX_RECORD, Result};
use lease::{Held, Lease};
use redb::{ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction};
use std::{collections::HashSet, path::Path};

mod beacon;
mod creation;
mod lease;

mod batch;
pub(crate) use batch::Batch;
mod fields;
mod ledger;
mod metadata;
mod migration;
use crate::schema::Schema;
use metadata::DELETED;
pub(crate) use metadata::MIGRATION_REQUIRED;
pub(crate) use migration::Registration;
mod changes;
mod duplicate;
mod export;
mod forget;
#[cfg(test)]
mod integrity;
mod pages;
pub(crate) mod publication;
mod relations;
pub(crate) mod requests;
mod shareable;
mod shrink;
mod slice;
mod staging;

const LOG: TableDefinition<u64, u64> = TableDefinition::new("index_v1_commits");
const CHANGES: TableDefinition<(u64, &str, u64), ()> = TableDefinition::new("index_v2_changes");

struct Tables {
    locations: String,
    bodies: String,
    edges: String,
}
impl Tables {
    fn new(name: &str) -> Self {
        let prefix = if name.is_empty() {
            "index_v1".to_owned()
        } else {
            format!("collection_{name}")
        };
        Self {
            locations: format!("{prefix}_locations"),
            bodies: format!("{prefix}_bodies"),
            edges: format!("{prefix}_edges"),
        }
    }
    fn locations(&self) -> TableDefinition<'_, (u64, u64), u64> {
        TableDefinition::new(&self.locations)
    }
    fn bodies(&self) -> TableDefinition<'_, (u64, u64), &'static [u8]> {
        TableDefinition::new(&self.bodies)
    }
    fn edges(&self) -> TableDefinition<'_, (u64, u64, u64), bool> {
        TableDefinition::new(&self.edges)
    }
}

pub(crate) struct Mutation {
    pub fields: crate::field::Keys,
    pub delete: bool,
    pub name: &'static str,
    pub id: u64,
    pub group: u64,
    pub expected: Option<u64>,
    pub body: Vec<u8>,
    pub links: Vec<crate::Link>,
}

pub(crate) struct IndexStore(Lease);

fn head(log: &impl ReadableTable<u64, u64>) -> Result<u64> {
    Ok(log.last()?.map_or(0, |(key, _)| key.value()))
}

fn location(
    locations: &impl ReadableTable<(u64, u64), u64>,
    id: u64,
    at: u64,
) -> Result<Option<(u64, u64)>> {
    let entry = locations
        .range((id, 0)..=(id, at))?
        .next_back()
        .transpose()?;
    Ok(entry.map(|(key, group)| (group.value(), key.value().1)))
}

impl IndexStore {
    pub(crate) fn open(
        path: &Path,
        cache_bytes: usize,
        schema: Schema,
        migrations: HashSet<String>,
    ) -> Result<Self> {
        Self::prepare(Lease::shared(path, cache_bytes)?, schema, migrations)
    }

    #[cfg(test)]
    pub(crate) fn prepare_schema(db: redb::Database, schema: Schema) -> Result<Self> {
        Self::prepare(Lease::exclusive(db), schema, HashSet::new())
    }

    fn prepare(lease: Lease, schema: Schema, migrations: HashSet<String>) -> Result<Self> {
        let tx = lease.begin_write()?;
        ledger::reject_undeclared(&tx.open_table(ledger::APPLIED)?, &migrations)?;
        metadata::initialize(&tx, &schema)?;
        tx.open_table(LOG)?;
        tx.open_table(requests::RECEIPTS)?;
        tx.open_table(CHANGES)?;
        relations::initialize(&tx)?;
        fields::initialize(&tx)?;
        forget::initialize(&tx)?;
        for name in std::iter::once("").chain(schema.keys().map(String::as_str)) {
            let t = Tables::new(name);
            tx.open_table(t.locations())?;
            tx.open_table(t.bodies())?;
            tx.open_table(t.edges())?;
        }
        tx.commit()?;
        lease.validate_on_reopen(Box::new(move |db| {
            metadata::unchanged(db, &schema)?;
            let applied = db.begin_read()?.open_table(ledger::APPLIED)?;
            ledger::reject_undeclared(&applied, &migrations)
        }));
        Ok(Self(lease))
    }

    pub(crate) fn revision(&self) -> Result<u64> {
        head(&self.0.begin_read()?.open_table(LOG)?)
    }

    fn read_at(&self, at: u64) -> Result<Held<ReadTransaction>> {
        let tx = self.read_remaining(at)?;
        forget::require(&tx, at, "revision forgotten")?;
        Ok(tx)
    }

    fn read_remaining(&self, at: u64) -> Result<Held<ReadTransaction>> {
        let tx = self.0.begin_read()?;
        if at > head(&tx.open_table(LOG)?)? {
            return Err("revision not yet available".into());
        }
        Ok(tx)
    }

    pub(crate) fn commit(&self, writes: &[Mutation]) -> Result<u64> {
        Self::publish(self.begin_write()?, writes)
    }

    fn publish(tx: Held<WriteTransaction>, writes: &[Mutation]) -> Result<u64> {
        let first = writes.first().ok_or("empty transaction")?;
        let current = head(&tx.open_table(LOG)?)?;
        let next = current.checked_add(1).ok_or("revision exhausted")?;
        {
            let mut changes = tx.open_table(CHANGES)?;
            for Mutation {
                name,
                id,
                group,
                delete,
                expected,
                body,
                ..
            } in writes
            {
                if body.len() > MAX_RECORD {
                    return Err("record too large".into());
                }
                if changes.insert((next, *name, *id), ())?.is_some() {
                    return Err("duplicate mutation".into());
                }
                let t = Tables::new(name);
                let mut locations = tx.open_table(t.locations())?;
                let old = location(&locations, *id, current)?;
                if old.map(|(_, v)| v) != *expected {
                    return Err("record version conflict".into());
                }
                if tx.open_table(DELETED)?.get((*name, *id))?.is_some() {
                    return Err("deleted identity".into());
                }
                if *delete {
                    tx.open_table(DELETED)?.insert((*name, *id), next)?;
                    let (g, _) = old.ok_or("missing delete target")?;
                    tx.open_table(t.edges())?.insert((g, *id, next), false)?;
                    continue;
                }
                let previous = old.map(|(g, _)| g);
                if previous != Some(*group) {
                    let mut edges = tx.open_table(t.edges())?;
                    if let Some(g) = previous {
                        edges.insert((g, *id, next), false)?;
                    }
                    edges.insert((*group, *id, next), true)?;
                }
                locations.insert((*id, next), *group)?;
                tx.open_table(t.bodies())?
                    .insert((*id, next), body.as_slice())?;
            }
        }
        relations::apply(&tx, writes, next)?;
        fields::apply(&tx, writes, next)?;
        metadata::finalize(&tx, next)?;
        tx.open_table(LOG)?.insert(next, first.id)?;
        tx.commit()?;
        Ok(next)
    }

    pub(crate) fn locate(&self, name: &str, id: u64, at: u64) -> Result<Option<(u64, u64)>> {
        let tx = self.read_at(at)?;
        if tx
            .open_table(DELETED)?
            .get((name, id))?
            .is_some_and(|r| r.value() <= at)
        {
            return Ok(None);
        }
        location(&tx.open_table(Tables::new(name).locations())?, id, at)
    }

    pub(crate) fn body(&self, name: &str, id: u64, version: u64, at: u64) -> Result<Vec<u8>> {
        let tx = self.read_at(at)?;
        let bodies = tx.open_table(Tables::new(name).bodies())?;
        let value = bodies.get((id, version))?.ok_or("missing body version")?;
        Ok(value.value().to_vec())
    }
}
mod ordered;
