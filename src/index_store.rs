//! Durable versioned indexes. Each read transaction can reconstruct any committed
//! revision, so snapshots need only retain their revision number.
use crate::{MAX_RECORD, Result};
use redb::{Database, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition};
use std::path::Path;

mod export;
#[cfg(test)]
mod integrity;
mod relations;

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
    pub name: &'static str,
    pub id: u64,
    pub group: u64,
    pub expected: Option<u64>,
    pub body: Vec<u8>,
    pub links: Vec<crate::Link>,
}

pub(crate) struct IndexStore(Database);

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
        path: impl AsRef<Path>,
        cache_bytes: usize,
        names: impl Iterator<Item = &'static str>,
    ) -> Result<Self> {
        let db = Database::builder()
            .set_cache_size(cache_bytes)
            .create(path)?;
        Self::prepare(db, names)
    }

    pub(crate) fn prepare(db: Database, names: impl Iterator<Item = &'static str>) -> Result<Self> {
        let tx = db.begin_write()?;
        tx.open_table(LOG)?;
        tx.open_table(CHANGES)?;
        tx.open_table(export::LINKS)?;
        relations::initialize(&tx)?;
        for name in std::iter::once("").chain(names) {
            let t = Tables::new(name);
            tx.open_table(t.locations())?;
            tx.open_table(t.bodies())?;
            tx.open_table(t.edges())?;
        }
        tx.commit()?;
        Ok(Self(db))
    }

    pub(crate) fn revision(&self) -> Result<u64> {
        head(&self.0.begin_read()?.open_table(LOG)?)
    }

    fn read_at(&self, at: u64) -> Result<ReadTransaction> {
        let tx = self.0.begin_read()?;
        if at > head(&tx.open_table(LOG)?)? {
            return Err("revision not yet available".into());
        }
        Ok(tx)
    }

    pub(crate) fn commit(&self, writes: &[Mutation]) -> Result<u64> {
        Self::publish(self.0.begin_write()?, writes)
    }

    pub(crate) fn create(&self, mut write: Mutation) -> Result<u64> {
        let tx = self.0.begin_write()?;
        // The writer lock spans both the high-water lookup and durable publication.
        let last = {
            let locations = tx.open_table(Tables::new(write.name).locations())?;
            locations.last()?.map_or(0, |(key, _)| key.value().0)
        };
        write.id = last.checked_add(1).ok_or("collection ID space exhausted")?;
        let id = write.id;
        Self::publish(tx, &[write])?;
        Ok(id)
    }

    fn publish(tx: redb::WriteTransaction, writes: &[Mutation]) -> Result<u64> {
        let first = writes.first().ok_or("empty transaction")?;
        let current = head(&tx.open_table(LOG)?)?;
        let next = current.checked_add(1).ok_or("revision exhausted")?;
        {
            let mut changes = tx.open_table(CHANGES)?;
            for Mutation {
                name,
                id,
                group,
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
        let mut history = tx.open_table(export::LINKS)?;
        for write in writes {
            let links: Vec<_> = write
                .links
                .iter()
                .map(|l| (l.field, l.target, l.id))
                .collect();
            history.insert(
                (next, write.name, write.id),
                bincode::serialize(&links)?.as_slice(),
            )?;
        }
        drop(history);
        // Keep the original revision directory. CHANGES lists every member of a commit.
        tx.open_table(LOG)?.insert(next, first.id)?;
        tx.commit()?;
        Ok(next)
    }

    pub(crate) fn locate(&self, name: &str, id: u64, at: u64) -> Result<Option<(u64, u64)>> {
        let tx = self.read_at(at)?;
        location(&tx.open_table(Tables::new(name).locations())?, id, at)
    }

    pub(crate) fn body(&self, name: &str, id: u64, version: u64) -> Result<Vec<u8>> {
        let tx = self.0.begin_read()?;
        let bodies = tx.open_table(Tables::new(name).bodies())?;
        let value = bodies.get((id, version))?.ok_or("missing body version")?;
        Ok(value.value().to_vec())
    }

    pub(crate) fn page(
        &self,
        name: &str,
        group: u64,
        at: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        let tx = self.read_at(at)?;
        let edges = tx.open_table(Tables::new(name).edges())?;
        let mut ids = Vec::new();
        let mut cursor = after;
        while ids.len() < limit {
            // Seek past all versions of the previous ID, including future changes.
            let start = match cursor {
                None => 0,
                Some(u64::MAX) => break,
                Some(id) => id + 1,
            };
            let mut candidates = edges.range((group, start, 0)..=(group, u64::MAX, u64::MAX))?;
            let Some((key, _)) = candidates.next().transpose()? else {
                break;
            };
            let id = key.value().1;
            cursor = Some(id);
            let mut versions = edges.range((group, id, 0)..=(group, id, at))?;
            if versions
                .next_back()
                .transpose()?
                .is_some_and(|(_, active)| active.value())
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}
