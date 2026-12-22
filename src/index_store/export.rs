use super::{CHANGES, IndexStore, LOG, Tables, head, location, relations::OUTGOING};
use crate::{
    Database, Result,
    manifest::{Entry, Manifest, optional_head},
    segments::{Batch, Disk},
};
use redb::ReadableTable;
use redb::{ReadableDatabase, TableDefinition};
use std::path::Path;

pub(super) const LINKS: TableDefinition<(u64, &str, u64), &[u8]> =
    TableDefinition::new("segment_link_history");
const ID: TableDefinition<u8, u128> = TableDefinition::new("segment_source_id");

impl IndexStore {
    fn identity(&self) -> Result<u128> {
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
        let identity = self.identity()?;
        let existing = optional_head(disk.head())?;
        let bootstrap = existing.is_none();
        let mut manifest = existing.unwrap_or(Manifest {
            history: None,
            identity,
            format: 2,
            commit_micros: None,
            schema: self.schema()?,
            revision: 0,
            indexed: 0,
            base: None,
            recent: None,
        });
        let tx = self.0.begin_read()?;
        let end = head(&tx.open_table(LOG)?)?;
        if manifest.identity != identity || manifest.revision > end {
            return Err("foreign or newer publication".into());
        }
        let mut batch = Batch::new(&disk);
        let mut sorted = std::collections::BTreeMap::new();
        if manifest.revision < end {
            let changes = tx.open_table(CHANGES)?;
            let times = tx.open_table(super::metadata::TIMES)?;
            let outgoing = tx.open_multimap_table(OUTGOING)?;
            let deleted = tx.open_table(super::DELETED)?;
            let history = tx.open_table(LINKS)?;
            let values = tx.open_table(super::fields::VALUES)?;
            let mut active = manifest.revision;
            for item in changes.range((manifest.revision + 1, "", 0)..)? {
                let (k, _) = item?;
                let (revision, name, id) = k.value();
                if !bootstrap && active != revision {
                    if revision != active + 1 {
                        return Err("change log gap".into());
                    }
                    manifest.revision = active;
                    manifest.commit_micros = times.get(active)?.map(|v| v.value());
                    if active - manifest.indexed >= 128 {
                        manifest.fold(&batch)?;
                    }
                    batch.retain_roots([manifest.base, manifest.recent, manifest.history])?;
                    manifest.archive(&batch)?;
                    active = revision;
                }
                if let Some(del) = deleted.get((name, id))? {
                    if bootstrap {
                        continue;
                    }
                    if del.value() == revision {
                        super::fields::publish(
                            &values,
                            (name, id, revision),
                            false,
                            &mut manifest,
                            &batch,
                            &mut sorted,
                        )?;
                        manifest.delete(&batch, name, id)?;
                        continue;
                    }
                }
                let tables = Tables::new(name);
                let (group, version) = location(
                    &tx.open_table(tables.locations())?,
                    id,
                    if bootstrap { end } else { revision },
                )?
                .ok_or("missing record")?;
                // Only the final version in this pinned read transaction enters this manifest.
                if version != revision {
                    continue;
                }
                let body = batch.body(
                    tx.open_table(tables.bodies())?
                        .get((id, version))?
                        .ok_or("missing body")?
                        .value(),
                )?;
                let links = if !bootstrap {
                    let bytes = history
                        .get((revision, name, id))?
                        .ok_or("missing relation history")?;
                    bincode::deserialize(bytes.value())?
                } else {
                    let mut links = Vec::new();
                    for edge in outgoing.get((name, id))? {
                        let edge = edge?;
                        let (field, target, to) = edge.value();
                        links.push((field.to_owned(), target.to_owned(), to));
                    }
                    links
                };
                super::fields::publish(
                    &values,
                    (name, id, revision),
                    bootstrap,
                    &mut manifest,
                    &batch,
                    &mut sorted,
                )?;
                let entry = Entry {
                    group,
                    version,
                    body,
                    links,
                };
                if bootstrap && manifest.recent.is_none() {
                    for k in entry.memberships(name, id)? {
                        sorted.insert(k, vec![1]);
                    }
                    sorted.insert(
                        crate::manifest::primary(name, id)?,
                        bincode::serialize(&entry)?,
                    );
                    if sorted.len() >= 65536 {
                        manifest.recent = crate::tree::build(&batch, std::mem::take(&mut sorted))?;
                    }
                } else {
                    manifest.change(&batch, name, id, entry)?;
                }
                if batch.full() {
                    batch.retain_roots([manifest.base, manifest.recent, manifest.history])?;
                    batch.flush()?;
                }
            }
            if !bootstrap && active != end {
                return Err("incomplete change log".into());
            }
            manifest.revision = end;
            manifest.commit_micros = times.get(end)?.map(|v| v.value());
        }
        if !sorted.is_empty() {
            manifest.recent = crate::tree::build(&batch, sorted)?;
        }
        if checkpoint || manifest.revision - manifest.indexed >= 128 {
            manifest.fold(&batch)?;
        }
        batch.retain_roots([manifest.base, manifest.recent, manifest.history])?;
        batch.flush()?;
        disk.publish(&bincode::serialize(&manifest)?)?;
        Ok(end)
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
}
