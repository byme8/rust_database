use super::RemotePeer;
use crate::{
    Result,
    manifest::optional_head,
    segments::{Blocks, Disk, Hash},
    walk::Walker,
};
use std::path::Path;

struct CopyBlocks<'a> {
    local: Disk,
    source: &'a dyn Blocks,
}

impl Blocks for CopyBlocks<'_> {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        if let Ok(bytes) = self.local.get(key) {
            return Ok(bytes);
        }
        let bytes = self.source.get(key)?;
        if self.local.put(&bytes)? != key {
            return Err("mirror block identity mismatch".into());
        }
        Ok(bytes)
    }

    fn put(&self, _: &[u8]) -> Result<Hash> {
        Err("read-only mirror source".into())
    }
}

impl RemotePeer {
    pub fn mirror(&self, path: impl AsRef<Path>) -> Result<u64> {
        let view = self.snapshot();
        let mut local = Disk::open(path.as_ref())?;
        let _lock = local.claim("mirror")?;
        local.packs = false;
        if let Some(old) = optional_head(local.head())? {
            old.precedes(&view.manifest)?;
            if old.revision == view.revision() && old.indexed > view.indexed_revision() {
                return Err("mirror has a newer checkpoint".into());
            }
        }
        let blocks = CopyBlocks {
            local,
            source: &*view.client,
        };
        Walker::new(&blocks).read_every_block(&view.manifest)?;
        blocks.local.publish(&bincode::serialize(&view.manifest)?)?;
        Ok(view.revision())
    }
}
