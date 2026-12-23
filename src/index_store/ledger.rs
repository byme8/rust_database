use super::{Batch, DELETED, LOG, Mutation, Tables, head};
use crate::{
    Database, Result, Transaction,
    migrations::{AppliedMigration, NamedMigration, retirement},
};
use redb::{ReadableTable, TableDefinition};
use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const APPLIED: TableDefinition<u64, (&str, u64, u64)> =
    TableDefinition::new("applied_migrations_v1");

const READ_CACHE: usize = 4 * 1024 * 1024;

impl Database {
    pub fn migrations(&self) -> Result<Vec<AppliedMigration>> {
        list(&self.0.0.begin_read()?.open_table(APPLIED)?)
    }

    pub(crate) fn apply(&self, migration: &NamedMigration) -> Result<()> {
        self.once(migration.name, |tx| {
            (migration.run)(&self.peer(READ_CACHE)?.snapshot(), tx)
        })
    }

    pub(crate) fn retire(&self, collection: &'static str) -> Result<()> {
        self.once(&retirement(collection), |tx| {
            let mut live = BTreeMap::new();
            {
                let writer = tx.batch.acquire()?;
                let tables = Tables::new(collection);
                for row in writer.open_table(tables.locations())?.iter()? {
                    let (id, version) = row?.0.value();
                    live.insert(id, version);
                }
                let deleted = writer.open_table(DELETED)?;
                for row in deleted.range((collection, 0)..=(collection, u64::MAX))? {
                    live.remove(&row?.0.value().1);
                }
            }
            for (id, version) in live {
                tx.batch.push(Mutation::deletion(collection, id, version));
            }
            Ok(())
        })
    }

    fn once(
        &self,
        name: &str,
        change: impl FnOnce(&mut Transaction<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut tx = Transaction {
            registry: &self.1,
            batch: Batch::new(self.0.clone()),
        };
        let applied = list(&tx.batch.acquire()?.open_table(APPLIED)?)?;
        if applied.iter().any(|done| done.name == name) {
            return Ok(());
        }
        change(&mut tx)?;
        self.validate(&tx.batch.writes)?;
        let changed = u64::from(!tx.batch.writes.is_empty());
        {
            let writer = tx.batch.acquire()?;
            let revision = head(&writer.open_table(LOG)?)? + changed;
            let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
            writer
                .open_table(APPLIED)?
                .insert(applied.len() as u64, (name, revision, now))?;
        }
        if changed == 0 {
            return tx.batch.commit_without_revision();
        }
        tx.batch.commit()?;
        Ok(())
    }
}

pub(super) fn reject_undeclared(
    applied: &impl ReadableTable<u64, (&'static str, u64, u64)>,
    declared: &HashSet<String>,
) -> Result<()> {
    for AppliedMigration { name, .. } in list(applied)? {
        if !declared.contains(&name) {
            return Err(format!(
                "migration {name} ran on this file but is not declared here: use the newer version of this application"
            )
            .into());
        }
    }
    Ok(())
}

fn list(
    table: &impl ReadableTable<u64, (&'static str, u64, u64)>,
) -> Result<Vec<AppliedMigration>> {
    let mut applied = Vec::new();
    for row in table.iter()? {
        let (_, value) = row?;
        let (name, revision, applied_micros) = value.value();
        applied.push(AppliedMigration {
            name: name.into(),
            revision,
            applied_micros,
        });
    }
    Ok(applied)
}
