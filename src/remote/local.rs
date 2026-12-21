use super::{Manifest, RemoteSnapshot};
use crate::{
    Result,
    cache::Cache,
    segments::{Blocks, Disk, Hash},
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

struct Local {
    disk: Disk,
    cache: Mutex<Cache<Hash, Vec<u8>>>,
}

impl Blocks for Local {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
            return Ok(bytes);
        }
        let bytes = self.disk.get(key)?;
        self.cache
            .lock()
            .unwrap()
            .insert(key, bytes.clone(), bytes.len());
        Ok(bytes)
    }
    fn put(&self, _: &[u8]) -> Result<Hash> {
        Err("read-only snapshot".into())
    }
}

impl RemoteSnapshot {
    /// Unix microseconds for this commit, absent on legacy revisions and revision zero.
    pub fn commit_micros(&self) -> Option<u64> {
        self.manifest.commit_micros
    }

    /// Pin the latest published roots without starting a server or opening redb.
    pub fn open_local(path: impl AsRef<Path>, cache_bytes: usize) -> Result<Self> {
        let disk = Disk::open(path.as_ref())?;
        let manifest = Manifest::decode(&disk.head()?)?;
        let client = Arc::new(Local {
            disk,
            cache: Mutex::new(Cache::new(cache_bytes)),
        });
        Ok(Self { client, manifest })
    }
}
