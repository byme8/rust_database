use super::{IndexStore, Mutation};
use crate::{
    Database, Result,
    schema::{Schema, reject_unversioned_change},
};
use redb::{ReadableDatabase, ReadableTable, TableDefinition, TableHandle, WriteTransaction};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const SCHEMA: TableDefinition<u8, &[u8]> = TableDefinition::new("schema_v1");
pub(super) const TIMES: TableDefinition<u64, u64> = TableDefinition::new("commit_microseconds_v1");
pub(super) const DELETED: TableDefinition<(&str, u64), u64> = TableDefinition::new("deleted_v1");

pub(crate) const MIGRATION_REQUIRED: &str = "collection or codec mismatch: migration required";

pub(super) fn initialize(tx: &WriteTransaction, schema: &Schema) -> Result<()> {
    let mut table = tx.open_table(SCHEMA)?;
    let stored = table.get(0)?.map(|v| v.value().to_vec());
    if let Some(bytes) = stored {
        let old: Schema = bincode::deserialize(&bytes)?;
        reject_unversioned_change(&old, schema)?;
        if old != *schema {
            return Err(MIGRATION_REQUIRED.into());
        }
    } else {
        // Legacy files recorded names in their table layout but no codec identity.
        for table in tx.list_tables()? {
            if let Some(name) = table
                .name()
                .strip_prefix("collection_")
                .and_then(|s| s.strip_suffix("_locations"))
                && schema.get(name).is_none_or(|s| s.contains('\0'))
            {
                return Err("legacy collection missing or requires index backfill".into());
            }
        }
        table.insert(0, bincode::serialize(schema)?.as_slice())?;
    }
    tx.open_table(TIMES)?;
    tx.open_table(DELETED)?;
    Ok(())
}

pub(super) fn unchanged(db: &redb::Database, schema: &Schema) -> Result<()> {
    let bytes = db.begin_read()?.open_table(SCHEMA)?.get(0)?;
    if bytes.is_none_or(|v| bincode::serialize(schema).ok().as_deref() != Some(v.value())) {
        return Err("schema changed by another instance: reopen the database".into());
    }
    Ok(())
}

pub(super) fn finalize(tx: &WriteTransaction, revision: u64) -> Result<()> {
    let mut times = tx.open_table(TIMES)?;
    let previous = times.last()?.map_or(0, |(_, v)| v.value());
    let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    times.insert(revision, now.max(previous))?;
    Ok(())
}

impl IndexStore {
    pub(super) fn schema(&self) -> Result<Schema> {
        let tx = self.0.begin_read()?;
        let bytes = tx.open_table(SCHEMA)?.get(0)?.ok_or("no schema")?;
        Ok(bincode::deserialize(bytes.value())?)
    }
}
impl Database {
    pub fn commit_micros(&self, revision: u64) -> Result<Option<u64>> {
        Ok(self
            .0
            .0
            .begin_read()?
            .open_table(TIMES)?
            .get(revision)?
            .map(|v| v.value()))
    }
    pub fn revision_at_micros(&self, at: u64) -> Result<Option<u64>> {
        let tx = self.0.0.begin_read()?;
        let times = tx.open_table(TIMES)?;
        let Some((k, _)) = times.first()? else {
            return Ok(None);
        };
        let mut lo = k.value();
        let mut hi = times.last()?.unwrap().0.value();
        let mut found = None;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            if times.get(mid)?.ok_or("timestamp gap")?.value() <= at {
                found = Some(mid);
                if mid == hi {
                    break;
                }
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }
        Ok(found)
    }
}

impl Mutation {
    pub(crate) fn deletion(name: &'static str, id: u64, expected: u64) -> Self {
        Self {
            name,
            id,
            expected: Some(expected),
            group: 0,
            body: vec![],
            links: vec![],
            fields: vec![],
            delete: true,
        }
    }
}
impl Database {
    pub fn delete(&self, id: u64, expected: u64) -> Result<u64> {
        self.0.commit(&[Mutation::deletion("", id, expected)])
    }
}
