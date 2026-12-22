//! In-process query peers sharing a durable source and independent read caches.
mod fields;
mod sync;
use crate::{Result, cache::Cache, index_store::IndexStore};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

pub struct Database(
    pub(crate) Arc<IndexStore>,
    pub(crate) crate::collections::Registry,
);

#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub id: u64,
    pub group: u64,
    pub version: u64,
    pub body: Vec<u8>,
}

impl Database {
    /// Open the indexed database. The budget here is for redb's page cache.
    pub fn open(path: impl AsRef<Path>, cache_bytes: usize) -> Result<Self> {
        Self::builder().cache_bytes(cache_bytes).open(path)
    }

    pub fn insert(&self, id: u64, group: u64, body: &[u8]) -> Result<u64> {
        self.write("", id, group, None, body)
    }

    /// Atomically replace a record and its group membership if its version matches.
    pub fn update(&self, id: u64, expected_version: u64, group: u64, body: &[u8]) -> Result<u64> {
        self.write("", id, group, Some(expected_version), body)
    }

    pub fn peer(&self, cache_bytes: usize) -> Result<Peer> {
        Ok(Peer(
            Arc::new(Mutex::new(State {
                source: self.0.clone(),
                revision: self.0.revision()?,
                online: true,
                cache: Cache::new(cache_bytes),
                stats: CacheStats::default(),
            })),
            self.1.clone(),
        ))
    }
}

/// Logical source requests, independent of redb's internal page cache.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub struct CacheStats {
    pub index_reads: usize,
    pub body_reads: usize,
    pub used_bytes: usize,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Field(&'static str, Arc<[u8]>, u64, Option<u64>),
    Location(&'static str, u64, u64),
    Body(&'static str, u64, u64),
    Related(&'static str, crate::Link, u64, Option<u64>),
    Page(&'static str, u64, u64, Option<u64>),
}

#[derive(Clone)]
enum Value {
    Location(Option<(u64, u64)>),
    Body(Arc<[u8]>),
    Page(Arc<[u64]>),
}

const PAGE_SIZE: usize = 64;

struct State {
    source: Arc<IndexStore>,
    revision: u64,
    online: bool,
    cache: Cache<Key, Value>,
    stats: CacheStats,
}

impl State {
    fn read(&mut self, key: Key) -> Result<Value> {
        if let Some(value) = self.cache.get(&key) {
            return Ok(value);
        }
        if !self.online {
            return Err("missing segment while offline".into());
        }
        let extra = if let Key::Field(_, ref prefix, ..) = key {
            prefix.len()
        } else {
            0
        };
        let value = match key {
            Key::Field(_, ref prefix, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(self.source.field_page(prefix, at, after, PAGE_SIZE)?.into())
            }
            Key::Location(name, id, at) => {
                self.stats.index_reads += 1;
                Value::Location(self.source.locate(name, id, at)?)
            }
            Key::Related(name, link, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(
                    self.source
                        .related(name, link, at, after, PAGE_SIZE)?
                        .into(),
                )
            }
            Key::Page(name, group, at, after) => {
                self.stats.index_reads += 1;
                Value::Page(self.source.page(name, group, at, after, PAGE_SIZE)?.into())
            }
            Key::Body(name, id, version) => {
                self.stats.body_reads += 1;
                Value::Body(self.source.body(name, id, version)?.into())
            }
        };
        let payload = match &value {
            Value::Location(_) => 0,
            Value::Page(ids) => std::mem::size_of_val(ids.as_ref()),
            Value::Body(bytes) => bytes.len(),
        };
        self.cache.insert(
            key,
            value.clone(),
            size_of::<(Key, Value)>() + payload + extra,
        );
        Ok(value)
    }
}

#[derive(Clone)]
pub struct Peer(Arc<Mutex<State>>, pub(crate) crate::collections::Registry);

impl Peer {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            peer: self.clone(),
            revision: self.0.lock().unwrap().revision,
        }
    }

    /// Advance visibility only. Records stay at the source until requested.
    pub fn sync(&self) -> Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !state.online {
            return Err("peer offline".into());
        }
        state.advance()
    }

    pub fn set_online(&self, online: bool) {
        self.0.lock().unwrap().online = online;
    }

    pub fn stats(&self) -> CacheStats {
        let state = self.0.lock().unwrap();
        CacheStats {
            used_bytes: state.cache.used(),
            ..state.stats
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub(crate) peer: Peer,
    revision: u64,
}

impl Snapshot {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn get(&self, id: u64) -> Result<Option<Record>> {
        self.read_record("", id)
    }
    pub(crate) fn read_record(&self, name: &'static str, id: u64) -> Result<Option<Record>> {
        let mut state = self.peer.0.lock().unwrap();
        let Value::Location(location) = state.read(Key::Location(name, id, self.revision))? else {
            unreachable!()
        };
        let Some((group, version)) = location else {
            return Ok(None);
        };
        let Value::Body(body) = state.read(Key::Body(name, id, version))? else {
            unreachable!()
        };
        Ok(Some(Record {
            id,
            group,
            version,
            body: body.to_vec(),
        }))
    }

    /// Ascending IDs strictly after the cursor. No entity bodies are loaded.
    pub fn ids(&self, group: u64, after: Option<u64>, limit: usize) -> Result<Vec<u64>> {
        self.read_ids("", group, after, limit)
    }
    pub(crate) fn read_ids(
        &self,
        name: &'static str,
        group: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        self.pages(after, limit, |cursor| {
            Key::Page(name, group, self.revision, cursor)
        })
    }
    pub(crate) fn read_related(
        &self,
        name: &'static str,
        link: crate::Link,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        self.pages(after, limit, |cursor| {
            Key::Related(name, link, self.revision, cursor)
        })
    }
    fn pages(
        &self,
        mut after: Option<u64>,
        limit: usize,
        key_for: impl Fn(Option<u64>) -> Key,
    ) -> Result<Vec<u64>> {
        let mut ids = Vec::new();
        while ids.len() < limit && after != Some(u64::MAX) {
            let key = key_for(after);
            let Value::Page(page) = self.peer.0.lock().unwrap().read(key)? else {
                unreachable!()
            };
            ids.extend(page.iter().take(limit - ids.len()).copied());
            if page.len() < PAGE_SIZE {
                break;
            }
            after = page.last().copied();
        }
        Ok(ids)
    }
}
