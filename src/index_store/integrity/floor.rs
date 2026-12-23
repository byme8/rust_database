use super::{CHANGES, ensure};
use crate::{
    Result,
    field::Keys,
    index_store::{DELETED, IndexStore, fields},
};
use redb::ReadableTable;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Versions = BTreeSet<(u64, String, u64)>;

pub(super) struct Floor {
    pub at: u64,
    survivors: BTreeMap<(String, u64), u64>,
}

impl Floor {
    pub fn new(at: u64, versions: &Versions) -> Result<Self> {
        let mut survivors = BTreeMap::new();
        for (revision, name, id) in versions.iter().filter(|v| v.0 <= at) {
            let second = survivors.insert((name.clone(), *id), *revision);
            ensure(second.is_none(), "forgotten version still stored")?;
        }
        Ok(Self { at, survivors })
    }

    pub fn row_revision(&self, name: &str, id: u64, revision: u64, active: bool) -> Result<u64> {
        if revision > self.at {
            return Ok(revision);
        }
        ensure(active, "forgotten removal row still stored")?;
        let survivor = self.survivors.get(&(name.to_owned(), id)).copied();
        survivor
            .filter(|at| *at >= revision)
            .ok_or_else(|| "integrity: row of a forgotten record".into())
    }
}

impl IndexStore {
    pub(super) fn tombstones(&self) -> Result<BTreeMap<(String, u64), u64>> {
        let tx = self.0.begin_read()?;
        let mut deleted = BTreeMap::new();
        for row in tx.open_table(DELETED)?.iter()? {
            let (key, revision) = row?;
            let (name, id) = key.value();
            deleted.insert((name.to_owned(), id), revision.value());
        }
        Ok(deleted)
    }

    pub(super) fn verify_fields(&self, floor: u64, versions: &Versions) -> Result<()> {
        let tx = self.0.begin_read()?;
        let mut keys = BTreeSet::new();
        for row in tx.open_table(fields::VALUES)?.iter()? {
            let (key, value) = row?;
            let (name, id, revision) = key.value();
            ensure(
                versions.contains(&(revision, name.to_owned(), id)),
                "field values of a missing version",
            )?;
            let stored: Keys = bincode::deserialize(value.value())?;
            keys.extend(stored.into_iter().map(|(key, _)| (key, id, revision)));
        }
        for row in tx.open_table(fields::EDGES)?.iter()? {
            let (key, active) = row?;
            let (key, id, revision) = key.value();
            if revision <= floor {
                let kept = active.value() && keys.contains(&(key.to_vec(), id, revision));
                ensure(kept, "index key of a forgotten version")?;
            }
        }
        Ok(())
    }

    pub(super) fn changes(&self) -> Result<Versions> {
        let tx = self.0.begin_read()?;
        let mut changes = BTreeSet::new();
        for row in tx.open_table(CHANGES)?.iter()? {
            let (key, _) = row?;
            let (revision, name, id) = key.value();
            changes.insert((revision, name.to_owned(), id));
        }
        Ok(changes)
    }
}
