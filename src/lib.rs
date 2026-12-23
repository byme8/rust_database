//! Embedded indexed database and separate byte-store replication prototype.
#![doc = include_str!("../specification/collections.md")]
use redb::{Database as Redb, ReadableDatabase, ReadableTable, TableDefinition};
use std::path::Path;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const META: TableDefinition<u8, (u128, bool)> = TableDefinition::new("identity_v1");
const LOG: TableDefinition<u64, u64> = TableDefinition::new("revision_to_id");
const HISTORY: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("versions");
pub const MAX_RECORD: usize = 1024 * 1024;

pub struct Store {
    db: Redb,
    identity: u128,
    writer: bool,
}

impl Store {
    /// Choose a unique identity per independent writer and reuse it for its followers.
    pub fn open(
        path: impl AsRef<Path>,
        identity: u128,
        writer: bool,
        cache_bytes: usize,
    ) -> Result<Self> {
        let db = Redb::builder().set_cache_size(cache_bytes).create(path)?;
        let tx = db.begin_write()?;
        {
            let mut meta = tx.open_table(META)?;
            let stored = meta.get(0)?.map(|v| v.value());
            match stored {
                Some(pair) if pair != (identity, writer) => {
                    return Err("wrong database or role".into());
                }
                None => {
                    meta.insert(0, (identity, writer))?;
                }
                _ => {}
            }
            tx.open_table(LOG)?;
            tx.open_table(HISTORY)?;
        }
        tx.commit()?;
        Ok(Self {
            db,
            identity,
            writer,
        })
    }

    pub fn revision(&self) -> Result<u64> {
        let log = self.db.begin_read()?.open_table(LOG)?;
        Ok(log.last()?.map_or(0, |(k, _)| k.value()))
    }

    pub fn get_at(&self, id: u64, revision: u64) -> Result<Option<Vec<u8>>> {
        let tx = self.db.begin_read()?;
        let head = tx.open_table(LOG)?.last()?.map_or(0, |(k, _)| k.value());
        if revision > head {
            return Err("revision not yet available".into());
        }
        let history = tx.open_table(HISTORY)?;
        let entry = history
            .range((id, 0)..=(id, revision))?
            .next_back()
            .transpose()?;
        Ok(entry.map(|(_, v)| v.value().to_vec()))
    }

    pub fn put(&self, id: u64, value: &[u8]) -> Result<u64> {
        if !self.writer {
            return Err("read-only replica".into());
        }
        self.append(id, value, None)
    }

    fn append(&self, id: u64, value: &[u8], incoming: Option<u64>) -> Result<u64> {
        if value.len() > MAX_RECORD {
            return Err("record too large".into());
        }
        let tx = self.db.begin_write()?;
        let revision = {
            let mut log = tx.open_table(LOG)?;
            let mut history = tx.open_table(HISTORY)?;
            let head = log.last()?.map_or(0, |(k, _)| k.value());
            if let Some(seq) = incoming
                && seq <= head
            {
                if log.get(seq)?.is_some_and(|v| v.value() == id)
                    && history.get((id, seq))?.is_some_and(|v| v.value() == value)
                {
                    return Ok(seq);
                }
                return Err("conflicting replay".into());
            }
            let next = head.checked_add(1).ok_or("revision exhausted")?;
            if incoming.is_some_and(|seq| seq != next) {
                return Err("revision gap".into());
            }
            history.insert((id, next), value)?;
            log.insert(next, id)?;
            next
        };
        tx.commit()?;
        Ok(revision)
    }

    /// Pull up to limit commits, keeping only one payload in flight.
    pub fn pull(&self, source: &Self, limit: usize) -> Result<usize> {
        if self.writer || !source.writer || self.identity != source.identity {
            return Err("invalid replication source or destination".into());
        }
        let from = self.revision()?;
        let tx = source.db.begin_read()?;
        let log = tx.open_table(LOG)?;
        let history = tx.open_table(HISTORY)?;
        if from > log.last()?.map_or(0, |(k, _)| k.value()) {
            return Err("source behind replica".into());
        }
        let mut count = 0;
        for entry in log
            .range((std::ops::Bound::Excluded(from), std::ops::Bound::Unbounded))?
            .take(limit)
        {
            let (seq, id) = entry?;
            let payload = history
                .get((id.value(), seq.value()))?
                .ok_or("missing version")?;
            self.append(id.value(), payload.value(), Some(seq.value()))?;
            count += 1;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_checks_gaps_and_conflicting_replays() -> Result<()> {
        let db = Redb::builder().create_with_backend(redb::backends::InMemoryBackend::new())?;
        let peer = Store {
            db,
            identity: 1,
            writer: false,
        };
        assert!(peer.append(1, b"gap", Some(2)).is_err());
        assert_eq!(peer.append(1, b"first", Some(1))?, 1);
        assert_eq!(peer.append(1, b"first", Some(1))?, 1);
        assert!(peer.append(2, b"first", Some(1)).is_err());
        assert!(peer.append(1, b"changed", Some(1)).is_err());
        assert_eq!(peer.revision()?, 1);
        assert_eq!(peer.get_at(1, 1)?, Some(b"first".to_vec()));
        Ok(())
    }
}

mod cache;
mod index_store;
mod peer;
pub use peer::{CacheStats, Database, Peer, Record, Snapshot};
mod field;
mod index;
pub use index::Index;
mod layout;
pub use layout::Layout;
mod collections;
mod schema;
pub use collections::{
    Builder, Collection, Entity, Pending, RawCollection, ReadCollection, Transaction,
};
mod migrations;
pub use migrations::{AppliedMigration, DataMigration, MigrationProgress};
mod reference;
pub use reference::{Id, Link};
mod board;
pub mod discussion;
mod manifest;
mod remote;
mod segments;
mod tree;
mod walk;
pub use remote::RemoteSnapshot as PublishedSnapshot;
pub use remote::{RemotePeer, RemoteSnapshot};
pub use segments::{Compaction, SegmentServer};
mod background;
pub use background::ReplicationWorker;
#[cfg(test)]
mod suite;

mod subscription;
pub use index_store::requests::{CommitChanges, Receipt, RecordChange, Version};
pub use subscription::{Event, RowChange, Subscription};

mod key;
mod query;
pub use key::OrderKey;
pub use query::{Cursor, Page, Query, Reader, Row};
pub use rust_database_derive::{Entity, Layout};
#[doc(hidden)]
pub mod derived {
    pub use crate::key::{Reference, decode, encode, index_key};
    pub use crate::layout::{Shape, fingerprinted};
}
pub fn decode_previous<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    key::decode_body(body)
}

mod delete;
pub use delete::DeletePlan;
mod transport;
#[cfg(feature = "tls")]
pub use transport::Credentials;
