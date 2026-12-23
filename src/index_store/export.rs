use super::{IndexStore, publication::Publication};
use crate::{
    Database, Result,
    manifest::Manifest,
    segments::{Compaction, Disk},
};
use redb::{ReadableTable, TableDefinition};
use std::{fs::File, path::Path, time::Duration};

pub(super) const LINKS: TableDefinition<(u64, &str, u64), &[u8]> =
    TableDefinition::new("segment_link_history");
pub(super) const ID: TableDefinition<u8, u128> = TableDefinition::new("segment_source_id");
const SLICE: Duration = Duration::from_millis(20);

impl IndexStore {
    pub(super) fn identity(&self) -> Result<u128> {
        let tx = self.begin_write()?;
        let identity = {
            let mut ids = tx.open_table(ID)?;
            let old = ids.get(0)?.map(|v| v.value());
            if let Some(id) = old {
                return Ok(id);
            }
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
            let id = u128::from_be_bytes(bytes);
            ids.insert(0, id)?;
            id
        };
        tx.commit()?;
        Ok(identity)
    }

    fn export(&self, path: &Path, checkpoint: bool) -> Result<u64> {
        let disk = Disk::open(path)?;
        let _lock = disk.claim("publisher")?;
        let mut publication = Publication::begin(self, &disk)?;
        while publication.step(SLICE)? {}
        publication.finish(checkpoint)
    }
}

impl Database {
    /// Publish one consistent latest view, preserving existing immutable blocks.
    pub fn publish(&self, path: impl AsRef<Path>) -> Result<u64> {
        self.0.export(path.as_ref(), false)
    }
    /// Merge the recent index into the base and atomically replace HEAD.
    pub fn checkpoint(&self, path: impl AsRef<Path>) -> Result<u64> {
        self.0.export(path.as_ref(), true)
    }

    pub fn collect_unreachable_packs(&self, path: impl AsRef<Path>) -> Result<usize> {
        let (disk, _lock, head) = self.0.owned_publication(path.as_ref())?;
        disk.sweep(&head)
    }

    pub fn compact_publication(
        &self,
        path: impl AsRef<Path>,
        oldest_revision: u64,
    ) -> Result<Compaction> {
        let (disk, _lock, head) = self.0.owned_publication(path.as_ref())?;
        disk.compact(&head, oldest_revision)
    }
}

impl IndexStore {
    fn owned_publication(&self, path: &Path) -> Result<(Disk, File, Manifest)> {
        let disk = Disk::published(path)?;
        let lock = disk.claim("publisher")?;
        let head = Manifest::decode(&disk.head()?)?;
        if head.identity != self.identity()? {
            return Err("foreign publication".into());
        }
        Ok((disk, lock, head))
    }
}
