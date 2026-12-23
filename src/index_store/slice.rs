use super::{
    CHANGES, DELETED, IndexStore, Tables, export::LINKS, fields, forget, location,
    relations::OUTGOING,
};
use crate::{Result, schema::Schema};
use redb::ReadTransaction;
use std::{
    ops::Bound::{Excluded, Included, Unbounded},
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 8 << 20;
pub(super) const OVERTAKEN: &str =
    "publication is older than the forgotten history: publish to a new directory";

pub(super) type Position = (u64, String, u64);
type Links = Vec<(String, String, u64)>;

pub(super) struct Stored {
    pub group: u64,
    pub body: Vec<u8>,
    pub links: Links,
}

pub(super) struct Change {
    pub revision: u64,
    pub commit_micros: Option<u64>,
    pub name: String,
    pub id: u64,
    pub fields: fields::Difference,
    pub stored: Option<Stored>,
}

pub(super) struct Scope<'a> {
    pub after: u64,
    pub end: u64,
    pub oldest: u64,
    pub latest_only: bool,
    pub schema: &'a Schema,
}

pub(super) struct Slice {
    pub changes: Vec<Change>,
    pub resume: Option<Position>,
}

impl IndexStore {
    pub(super) fn read_slice(
        &self,
        scope: &Scope<'_>,
        from: Option<&Position>,
        budget: Duration,
    ) -> Result<Slice> {
        let tx = self.0.begin_read()?;
        forget::require(&tx, scope.oldest, OVERTAKEN)?;
        let started = Instant::now();
        let mut changes = Vec::new();
        let mut bytes = 0;
        let lower = match from {
            Some((revision, name, id)) => Excluded((*revision, name.as_str(), *id)),
            None => Included((scope.after + 1, "", 0)),
        };
        for row in tx.open_table(CHANGES)?.range((lower, Unbounded))? {
            let (key, _) = row?;
            let (revision, name, id) = key.value();
            if revision > scope.end {
                break;
            }
            if let Some(change) = scope.read(&tx, revision, name, id)? {
                bytes += change.stored.as_ref().map_or(0, |s| s.body.len());
                changes.push(change);
            }
            if started.elapsed() >= budget || bytes >= MAX_BYTES {
                return Ok(Slice {
                    changes,
                    resume: Some((revision, name.to_owned(), id)),
                });
            }
        }
        Ok(Slice {
            changes,
            resume: None,
        })
    }
}

impl Scope<'_> {
    fn read(
        &self,
        tx: &ReadTransaction,
        revision: u64,
        name: &str,
        id: u64,
    ) -> Result<Option<Change>> {
        let deleted = tx.open_table(DELETED)?.get((name, id))?.map(|d| d.value());
        if self.latest_only && deleted.is_some_and(|at| at <= self.end) {
            return Ok(None);
        }
        let stored = if deleted == Some(revision) {
            None
        } else {
            let tables = Tables::new(name);
            let locations = tx.open_table(tables.locations())?;
            let at = if self.latest_only { self.end } else { revision };
            let (group, version) = location(&locations, id, at)?.ok_or("missing record")?;
            if version != revision {
                return Ok(None);
            }
            let bodies = tx.open_table(tables.bodies())?;
            let body = bodies.get((id, version))?.ok_or("missing body")?;
            Some(Stored {
                group,
                body: body.value().to_vec(),
                links: self.links(tx, revision, name, id)?,
            })
        };
        let indexed = self.schema.get(name).is_some_and(|s| s.contains('\0'));
        Ok(Some(Change {
            revision,
            commit_micros: tx
                .open_table(super::metadata::TIMES)?
                .get(revision)?
                .map(|t| t.value()),
            fields: if indexed {
                let values = tx.open_table(fields::VALUES)?;
                fields::difference(&values, (name, id, revision), self.latest_only)?
            } else {
                fields::Difference::default()
            },
            name: name.to_owned(),
            id,
            stored,
        }))
    }

    fn links(&self, tx: &ReadTransaction, revision: u64, name: &str, id: u64) -> Result<Links> {
        if let Some(bytes) = tx.open_table(LINKS)?.get((revision, name, id))? {
            return Ok(bincode::deserialize(bytes.value())?);
        }
        if !self.latest_only {
            return Err("missing relation history".into());
        }
        let locations = tx.open_table(Tables::new(name).locations())?;
        let current = location(&locations, id, u64::MAX)?.map(|(_, version)| version);
        if current != Some(revision) || tx.open_table(DELETED)?.get((name, id))?.is_some() {
            return Err("record without relation history changed during publication: retry".into());
        }
        let mut links = Vec::new();
        for edge in tx.open_multimap_table(OUTGOING)?.get((name, id))? {
            let edge = edge?;
            let (field, target, to) = edge.value();
            links.push((field.to_owned(), target.to_owned(), to));
        }
        Ok(links)
    }
}
