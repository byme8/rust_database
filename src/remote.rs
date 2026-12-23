use crate::{
    Entity, Id, Record, Result,
    manifest::{self, Manifest},
    schema::Readable,
    segments::{Blocks, Client, Frame},
    tree,
};
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const UPDATE_REQUIRED: &str = "published data needs a newer version of this application";

/// A read-only peer with an independent persistent segment cache.
#[derive(Clone)]
pub struct RemotePeer {
    client: Arc<Client>,
    current: Arc<Mutex<Manifest>>,
    installing: Arc<Mutex<()>>,
    types: Arc<[Readable]>,
    outdated: Arc<AtomicBool>,
}

impl RemotePeer {
    #[cfg(feature = "tls")]
    pub fn submit(&self, id: u128, command: &[u8]) -> Result<crate::Receipt<Vec<u8>>> {
        self.client
            .submit(self.snapshot().manifest.identity, id, command)
    }

    pub fn snapshot(&self) -> RemoteSnapshot {
        RemoteSnapshot {
            client: self.client.clone(),
            manifest: self.current.lock().unwrap().clone(),
        }
    }
    /// Resolve a published commit without replaying all intervening revisions.
    pub fn snapshot_at(&self, revision: u64) -> Result<RemoteSnapshot> {
        self.snapshot().snapshot_at(revision)
    }

    pub fn reconnect(&self, addr: SocketAddr) -> Result<u64> {
        self.client.reconnect(addr)?;
        self.sync().inspect_err(|_| self.set_online(false))
    }
    pub fn set_online(&self, value: bool) {
        self.client.set_online(value)
    }
    /// Explicit maintenance pass. Removes older downloaded blocks, retaining HEAD.
    /// Evicted blocks can require network access even for a pinned snapshot.
    pub fn trim_disk_cache(&self, bytes: u64) -> Result<u64> {
        self.client.trim(bytes)
    }
    pub fn fetches(&self) -> usize {
        self.client.fetches()
    }
    pub fn sync(&self) -> Result<u64> {
        let _in_order = self.installing.lock().unwrap();
        self.install(self.client.head()?, false)
    }
    pub fn update_required(&self) -> bool {
        self.outdated.load(Ordering::Acquire)
    }

    pub(crate) fn receive(&self, socket: &mut Option<crate::transport::Socket>) -> Result<u64> {
        let snapshot = self.snapshot();
        match self.client.next_frame(socket, &snapshot.manifest)? {
            Frame::Commit(data) => {
                let _in_order = self.installing.lock().unwrap();
                self.install(data, true)
            }
            Frame::Heartbeat if self.update_required() => Err(UPDATE_REQUIRED.into()),
            Frame::Heartbeat => Ok(self.snapshot().revision()),
            Frame::HistoryPruned => {
                *socket = None;
                self.sync()
            }
        }
    }

    fn install(&self, data: Vec<u8>, ordered: bool) -> Result<u64> {
        let next = Manifest::decode(&data)?;
        let mut head = self.current.lock().unwrap();
        head.precedes(&next)?;
        let outdated = !next.readable_by(&self.types);
        self.outdated.store(outdated, Ordering::Release);
        if outdated {
            return Err(UPDATE_REQUIRED.into());
        }
        if ordered && next.revision > head.revision.saturating_add(1) {
            return Err("commit stream gap".into());
        }
        if next.supersedes(&head) {
            self.client.save_head(&data)?;
            *head = next;
        }
        Ok(head.revision)
    }
}

#[derive(Clone)]
pub struct RemoteSnapshot {
    client: Arc<dyn Blocks>,
    manifest: Manifest,
}
impl RemoteSnapshot {
    pub fn snapshot_at(&self, revision: u64) -> Result<Self> {
        let mut view = self.clone();
        if revision == view.revision() {
            return Ok(view);
        }
        if revision > view.revision() {
            return Err("future revision".into());
        }
        let bytes = tree::lookup(
            &*self.client,
            view.manifest.history,
            &revision.to_be_bytes(),
        )?
        .ok_or("revision predates publication")?;
        let historic = Manifest::decode(&bytes)?;
        if historic.identity != view.manifest.identity || historic.revision != revision {
            return Err("invalid history entry".into());
        }
        view.manifest = historic;
        Ok(view)
    }

    pub fn revision(&self) -> u64 {
        self.manifest.revision
    }
    pub fn indexed_revision(&self) -> u64 {
        self.manifest.indexed
    }

    pub fn get(&self, id: u64) -> Result<Option<Record>> {
        self.get_raw("", id)
    }
    pub fn get_raw(&self, name: &str, id: u64) -> Result<Option<Record>> {
        self.manifest.require_name(name)?;
        let Some(entry) = self.manifest.entry(&*self.client, name, id)? else {
            return Ok(None);
        };
        let body = self.client.get(entry.body)?;
        Ok(Some(Record {
            id,
            version: entry.version,
            group: entry.group,
            body,
        }))
    }

    pub fn resolve<T: Entity>(&self, id: Id<T>) -> Result<Option<T>> {
        crate::Reader::fetch(self, id)
    }

    pub fn ids(&self, group: u64, after: Option<u64>, limit: usize) -> Result<Vec<u64>> {
        self.collection_ids("", group, after, limit)
    }
    pub fn collection_ids(
        &self,
        name: &str,
        group: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        self.manifest.require_name(name)?;
        self.merge(&manifest::group(name, group)?, after, limit)
    }
    pub fn related<S: Entity, T: Entity>(
        &self,
        field: &str,
        target: Id<T>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Id<S>>> {
        self.manifest.require_reference::<S>(field)?;
        self.manifest.require::<T>()?;
        let prefix = manifest::relation(S::NAME, field, T::NAME, target.raw())?;
        Ok(self
            .merge(&prefix, after, limit)?
            .into_iter()
            .map(Id::new)
            .collect())
    }
}

mod local;
mod mirror;

mod merge;
mod open;
mod ordered;
mod reader;
