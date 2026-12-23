use super::{Batch, CHANGES, DELETED, LOG, Tables, head, metadata::TIMES};
use crate::{Database, Entity, Id, MAX_RECORD, Result, Transaction};
use bincode::Options;
use redb::{ReadableTable, TableDefinition};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub(super) const RECEIPTS: TableDefinition<u128, &[u8]> =
    TableDefinition::new("request_receipts_v1");

#[derive(Debug, PartialEq, Eq)]
pub struct Receipt<R> {
    pub revision: u64,
    pub value: R,
    pub replayed: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RecordChange {
    /// Empty for the unnamed byte collection.
    pub collection: String,
    pub id: u64,
    pub deleted: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CommitChanges {
    pub revision: u64,
    pub commit_micros: Option<u64>,
    pub records: Vec<RecordChange>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    pub revision: u64,
    pub deleted: bool,
    pub commit_micros: Option<u64>,
}

impl Database {
    /// Execute once per database and request ID. Include the operation, schema,
    /// caller scope and every argument in the canonical request bytes.
    /// Use the same result codec on retry. Only successful commits reserve IDs.
    pub fn transaction_once<R: Serialize + DeserializeOwned>(
        &self,
        id: u128,
        request: &[u8],
        build: impl FnOnce(&mut Transaction<'_>) -> Result<R>,
    ) -> Result<Receipt<R>> {
        let hash: [u8; 32] = Sha256::digest(request).into();
        let mut tx = Transaction {
            registry: &self.1,
            batch: Batch::new(self.0.clone()),
        };
        {
            let receipts = tx.batch.acquire()?.open_table(RECEIPTS)?;
            if let Some(record) = receipts.get(id)? {
                let (previous, revision, data): ([u8; 32], u64, &[u8]) =
                    bincode::deserialize(record.value())?;
                if previous != hash {
                    return Err("request ID reused with different input".into());
                }
                let value = decode_result(data)?;
                return Ok(Receipt {
                    revision,
                    value,
                    replayed: true,
                });
            }
        }
        let value = build(&mut tx)?;
        self.validate(&tx.batch.writes)?;
        let data = bincode::serialize(&value)?;
        if data.len() > MAX_RECORD {
            return Err("request result too large".into());
        }
        // Some Serde values encode successfully but cannot round-trip with bincode.
        // Never acknowledge a result which cannot be read back after a lost response.
        let value: R = decode_result(&data)?;
        {
            let writer = tx.batch.acquire()?;
            let next = head(&writer.open_table(LOG)?)?
                .checked_add(1)
                .ok_or("revision exhausted")?;
            let bytes = bincode::serialize(&(hash, next, data))?;
            writer.open_table(RECEIPTS)?.insert(id, bytes.as_slice())?;
        }
        let revision = tx.batch.commit()?;
        Ok(Receipt {
            revision,
            value,
            replayed: false,
        })
    }

    /// Page whole committed revisions in ascending order, without reading bodies.
    pub fn changes_since(&self, after: u64, limit: usize) -> Result<Vec<CommitChanges>> {
        let tx = self.0.read_remaining(after)?;
        let mut result: Vec<CommitChanges> = Vec::new();
        if limit == 0 || after == u64::MAX {
            return Ok(result);
        }
        let times = tx.open_table(TIMES)?;
        let deletes = tx.open_table(DELETED)?;
        for row in tx.open_table(CHANGES)?.range((after + 1, "", 0)..)? {
            let (key, _) = row?;
            let (revision, name, id) = key.value();
            if result.last().is_none_or(|last| last.revision != revision) {
                if result.len() == limit {
                    break;
                }
                result.push(CommitChanges {
                    revision,
                    commit_micros: times.get(revision)?.map(|t| t.value()),
                    records: vec![],
                });
            }
            result.last_mut().unwrap().records.push(RecordChange {
                collection: name.into(),
                id,
                deleted: deletes
                    .get((name, id))?
                    .is_some_and(|d| d.value() == revision),
            });
        }
        Ok(result)
    }

    /// Ascending versions, including any tombstone. Resolve bodies with snapshot_at.
    pub fn history<T: Entity>(&self, id: Id<T>, after: u64, limit: usize) -> Result<Vec<Version>> {
        self.collection::<T>()?;
        self.record_history(T::NAME, id.raw(), after, limit)
    }

    pub fn raw_history(&self, id: u64, after: u64, limit: usize) -> Result<Vec<Version>> {
        self.record_history("", id, after, limit)
    }

    fn record_history(
        &self,
        name: &str,
        id: u64,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Version>> {
        let tx = self.0.read_remaining(after)?;
        let mut result = Vec::new();
        if limit == 0 || after == u64::MAX {
            return Ok(result);
        }
        let times = tx.open_table(TIMES)?;
        let version = |revision, deleted| -> Result<_> {
            Ok(Version {
                revision,
                deleted,
                commit_micros: times.get(revision)?.map(|t| t.value()),
            })
        };
        let locations = tx.open_table(Tables::new(name).locations())?;
        for entry in locations
            .range((id, after + 1)..=(id, u64::MAX))?
            .take(limit)
        {
            let (key, _) = entry?;
            result.push(version(key.value().1, false)?);
        }
        if result.len() < limit
            && let Some(del) = tx.open_table(DELETED)?.get((name, id))?
            && del.value() > after
        {
            result.push(version(del.value(), true)?);
        }
        Ok(result)
    }
}

fn decode_result<R: DeserializeOwned>(data: &[u8]) -> Result<R> {
    Ok(bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_RECORD as u64)
        .reject_trailing_bytes()
        .deserialize(data)?)
}

// Persist only the numeric identity. The result codec supplies the collection type.
impl<T> Serialize for Id<T> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.raw())
    }
}
impl<'de, T> serde::Deserialize<'de> for Id<T> {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        u64::deserialize(deserializer).map(Self::new)
    }
}
