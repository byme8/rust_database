use super::{
    IndexStore, LOG, fields, forget, head,
    metadata::TIMES,
    slice::{Change, OVERTAKEN, Position, Scope},
};
use crate::{
    Result,
    manifest::{Entry, Manifest, optional_head, primary},
    schema::Schema,
    segments::{Batch, Disk},
    tree,
};
use std::{collections::BTreeMap, time::Duration};

const FOLD_AFTER: u64 = 128;
const SORTED_BUILD: usize = 65536;

pub(crate) struct Publication<'a> {
    store: &'a IndexStore,
    disk: &'a Disk,
    batch: Batch<'a>,
    manifest: Manifest,
    sorted: BTreeMap<Vec<u8>, Vec<u8>>,
    bootstrap: bool,
    rebuild: bool,
    after: u64,
    end: u64,
    target: u64,
    oldest: u64,
    end_micros: Option<u64>,
    active: (u64, Option<u64>),
    position: Option<Position>,
}

impl<'a> Publication<'a> {
    pub fn begin(store: &'a IndexStore, disk: &'a Disk) -> Result<Self> {
        let identity = store.identity()?;
        let existing = optional_head(disk.head())?;
        let schema = store.schema()?;
        let published = existing.as_ref().map(|m| m.revision);
        let rebuild = existing.as_ref().is_some_and(|m| m.schema != schema);
        let bootstrap = existing.is_none() || rebuild;
        let mut manifest = existing.unwrap_or(Manifest {
            history: None,
            identity,
            format: 2,
            commit_micros: None,
            schema: Schema::new(),
            revision: 0,
            indexed: 0,
            base: None,
            recent: None,
        });
        manifest.schema = schema;
        let tx = store.0.begin_read()?;
        let target = head(&tx.open_table(LOG)?)?;
        if manifest.identity != identity || manifest.revision > target {
            return Err("foreign or newer publication".into());
        }
        let oldest = published.unwrap_or(target);
        forget::require(&tx, oldest, OVERTAKEN)?;
        let end_micros = tx.open_table(TIMES)?.get(target)?.map(|t| t.value());
        if rebuild {
            (manifest.base, manifest.recent) = (None, None);
        }
        Ok(Self {
            store,
            disk,
            batch: Batch::new(disk),
            sorted: BTreeMap::new(),
            bootstrap,
            rebuild,
            after: if rebuild { 0 } else { manifest.revision },
            end: if rebuild { manifest.revision } else { target },
            target,
            oldest,
            end_micros,
            active: (manifest.revision, manifest.commit_micros),
            position: None,
            manifest,
        })
    }

    pub fn step(&mut self, budget: Duration) -> Result<bool> {
        if self.after == self.end {
            return self.resume_after_rebuild();
        }
        let scope = Scope {
            after: self.after,
            end: self.end,
            oldest: self.oldest,
            latest_only: self.bootstrap,
            schema: &self.manifest.schema,
        };
        let slice = self
            .store
            .read_slice(&scope, self.position.as_ref(), budget)?;
        for change in slice.changes {
            self.apply(change)?;
        }
        self.position = slice.resume;
        if self.position.is_none() {
            return self.resume_after_rebuild();
        }
        Ok(true)
    }

    fn resume_after_rebuild(&mut self) -> Result<bool> {
        if !self.rebuild {
            return Ok(false);
        }
        self.build_sorted()?;
        self.manifest.base = self.manifest.recent.take();
        self.manifest.indexed = self.manifest.revision;
        self.rebuild = false;
        self.bootstrap = false;
        self.after = self.manifest.revision;
        self.end = self.target;
        Ok(self.after != self.end)
    }

    fn build_sorted(&mut self) -> Result<()> {
        if !self.sorted.is_empty() {
            self.manifest.recent = tree::build(&self.batch, std::mem::take(&mut self.sorted))?;
        }
        Ok(())
    }

    fn apply(&mut self, change: Change) -> Result<()> {
        if !self.bootstrap && self.active.0 != change.revision {
            if change.revision != self.active.0 + 1 {
                return Err("change log gap".into());
            }
            self.archive()?;
            self.active = (change.revision, change.commit_micros);
        }
        let (name, id) = (change.name.as_str(), change.id);
        let body = match &change.stored {
            Some(stored) => Some(self.batch.body(&stored.body)?),
            None => None,
        };
        let sorting = self.bootstrap && self.manifest.recent.is_none();
        let sorted = sorting.then_some(&mut self.sorted);
        fields::publish(change.fields, id, &mut self.manifest, &self.batch, sorted)?;
        let (Some(stored), Some(body)) = (change.stored, body) else {
            return self.manifest.delete(&self.batch, name, id);
        };
        let entry = Entry {
            group: stored.group,
            version: change.revision,
            body,
            links: stored.links,
        };
        if sorting {
            for key in entry.memberships(name, id)? {
                self.sorted.insert(key, vec![1]);
            }
            self.sorted
                .insert(primary(name, id)?, bincode::serialize(&entry)?);
            if self.sorted.len() >= SORTED_BUILD {
                self.manifest.recent = tree::build(&self.batch, std::mem::take(&mut self.sorted))?;
            }
        } else {
            self.manifest.change(&self.batch, name, id, entry)?;
        }
        if self.batch.full() {
            self.retain()?;
            self.batch.flush()?;
        }
        Ok(())
    }

    fn archive(&mut self) -> Result<()> {
        (self.manifest.revision, self.manifest.commit_micros) = self.active;
        if self.manifest.revision - self.manifest.indexed >= FOLD_AFTER {
            self.manifest.fold(&self.batch)?;
        }
        self.retain()?;
        self.manifest.archive(&self.batch)
    }

    fn retain(&mut self) -> Result<()> {
        let head = &self.manifest;
        self.batch
            .retain_roots([head.base, head.recent, head.history])
    }

    pub fn finish(mut self, checkpoint: bool) -> Result<u64> {
        if !self.bootstrap && self.active.0 != self.end {
            return Err("incomplete change log".into());
        }
        self.manifest.revision = self.end;
        self.manifest.commit_micros = self.end_micros;
        self.build_sorted()?;
        if checkpoint || self.end - self.manifest.indexed >= FOLD_AFTER {
            self.manifest.fold(&self.batch)?;
        }
        self.retain()?;
        self.batch.flush()?;
        self.disk.publish(&bincode::serialize(&self.manifest)?)?;
        Ok(self.end)
    }
}
