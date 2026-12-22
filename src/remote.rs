use crate::{
    Entity, Id, Record, Result,
    manifest::{self, Manifest},
    segments::{Blocks, Client},
    tree,
};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};

/// A read-only peer with an independent persistent segment cache.
#[derive(Clone)]
pub struct RemotePeer {
    client: Arc<Client>,
    current: Arc<Mutex<Manifest>>,
}

fn check(old: &Manifest, new: &Manifest) -> Result<()> {
    if new.schema != old.schema || new.identity != old.identity || new.revision < old.revision {
        return Err("foreign or older database manifest".into());
    }
    Ok(())
}

impl RemotePeer {
    pub fn connect(addr: SocketAddr, path: &Path, bytes: usize) -> Result<Self> {
        let client = Client::open(addr, path, bytes)?;
        let data = match client.head() {
            Ok(bytes) => bytes,
            Err(err)
                if err.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
                    )
                }) =>
            {
                client.cached_head()?
            }
            Err(err) => return Err(err),
        };
        let next = Manifest::decode(&data)?;
        if let Ok(cached) = client.cached_head() {
            let old = Manifest::decode(&cached)?;
            check(&old, &next)?;
        }
        client.save_head(&data)?;
        Ok(Self {
            client: Arc::new(client),
            current: Arc::new(Mutex::new(next)),
        })
    }

    pub fn offline(path: &Path, bytes: usize) -> Result<Self> {
        let client = Client::open(([127, 0, 0, 1], 0).into(), path, bytes)?;
        client.set_online(false);
        let head = Manifest::decode(&client.cached_head()?)?;
        Ok(Self {
            client: Arc::new(client),
            current: Arc::new(Mutex::new(head)),
        })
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
        self.install(self.client.head()?, false)
    }

    pub(crate) fn receive(&self, socket: &mut Option<std::net::TcpStream>) -> Result<u64> {
        let snapshot = self.snapshot();
        match self.client.next_frame(socket, &snapshot.manifest)? {
            Some(data) => self.install(data, true),
            None => Ok(self.snapshot().revision()),
        }
    }

    fn install(&self, data: Vec<u8>, ordered: bool) -> Result<u64> {
        let next = Manifest::decode(&data)?;
        let mut head = self.current.lock().unwrap();
        check(&head, &next)?;
        if ordered && next.revision > head.revision.saturating_add(1) {
            return Err("commit stream gap".into());
        }
        if next.revision != head.revision || next.indexed > head.indexed {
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
        if historic.identity != view.manifest.identity
            || historic.revision != revision
            || historic.schema != view.manifest.schema
        {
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
        self.manifest.require(name, None)?;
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
        self.manifest
            .require(T::NAME, Some(&crate::field::schema::<T>()?))?;
        self.get_raw(T::NAME, id.raw())?
            .map(|r| T::decode(&r.body))
            .transpose()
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
        self.manifest.require(name, None)?;
        self.merge(&manifest::group(name, group)?, after, limit)
    }
    pub fn related<S: Entity, T: Entity>(
        &self,
        field: &str,
        target: Id<T>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Id<S>>> {
        self.manifest
            .require(S::NAME, Some(&crate::field::schema::<S>()?))?;
        self.manifest
            .require(T::NAME, Some(&crate::field::schema::<T>()?))?;
        let prefix = manifest::relation(S::NAME, field, T::NAME, target.raw())?;
        Ok(self
            .merge(&prefix, after, limit)?
            .into_iter()
            .map(Id::new)
            .collect())
    }

    fn merge(&self, prefix: &[u8], after: Option<u64>, limit: usize) -> Result<Vec<u64>> {
        let mut ids = Vec::new();
        let mut cursor = after.map(|id| manifest::key(prefix, id));
        while ids.len() < limit {
            let count = (limit - ids.len()).min(64);
            let scan = |root| tree::scan(&*self.client, root, prefix, cursor.as_deref(), count);
            let base = scan(self.manifest.base)?;
            let tail = scan(self.manifest.recent)?;
            // Only emit the interval fully covered by both sorted scans.
            let end = [&base, &tail]
                .into_iter()
                .filter(|rows| rows.len() == count)
                .map(|rows| rows.last().unwrap().0.clone())
                .min();
            let mut merged = BTreeMap::new();
            for (key, value) in base.into_iter().chain(tail) {
                if end.as_ref().is_none_or(|e| key <= *e) {
                    merged.insert(key, !value.is_empty());
                }
            }
            for (key, active) in merged {
                if active {
                    ids.push(u64::from_be_bytes(key[prefix.len()..].try_into()?));
                    if ids.len() == limit {
                        break;
                    }
                }
            }
            if end.is_none() {
                break;
            }
            cursor = end;
        }
        Ok(ids)
    }
}

mod local;
