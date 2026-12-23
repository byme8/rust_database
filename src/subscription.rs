//! Pull-based subscriptions replay pinned revisions without a per-consumer event queue.
use crate::{Database, Peer, RemotePeer, RemoteSnapshot, Result, Snapshot};
use std::collections::HashSet;
use std::hash::Hash;

#[derive(Debug, PartialEq, Eq)]
pub enum Event<K, V> {
    Initial {
        revision: u64,
        rows: Vec<(K, V)>,
    },
    Delta {
        revision: u64,
        changes: Vec<RowChange<K, V>>,
    },
    ResyncRequired,
}

/// Apply in order. Positions refer to the list after all preceding changes.
/// Move removes at `from`, then inserts at `to`.
#[derive(Debug, PartialEq, Eq)]
pub enum RowChange<K, V> {
    Removed { position: usize, key: K },
    Added { position: usize, key: K, value: V },
    Changed { position: usize, key: K, value: V },
    Moved { from: usize, to: usize, key: K },
}

type Query<K, V> = Box<dyn Fn(u64) -> Result<Vec<(K, V)>> + Send>;

/// Keeps one bounded result page and a revision cursor. Poll on a worker thread
/// if the query may perform disk or network I/O.
#[must_use]
pub struct Subscription<K, V> {
    head: Box<dyn Fn() -> Result<u64> + Send>,
    floor: Box<dyn Fn() -> Result<u64> + Send>,
    query: Query<K, V>,
    revision: u64,
    rows: Vec<(K, V)>,
    max_lag: u64,
    initial: bool,
    stale: bool,
}

fn validated<K: Eq + Hash, V>(rows: Vec<(K, V)>) -> Result<Vec<(K, V)>> {
    if rows.len() > 4096 {
        return Err("subscription exceeds 4096 rows".into());
    }
    let mut keys = HashSet::new();
    if rows.iter().any(|(key, _)| !keys.insert(key)) {
        return Err("duplicate subscription row key".into());
    }
    Ok(rows)
}

impl<K: Eq + Hash + Clone, V: PartialEq + Clone> Subscription<K, V> {
    fn new(
        max_lag: u64,
        head: impl Fn() -> Result<u64> + Send + 'static,
        floor: impl Fn() -> Result<u64> + Send + 'static,
        query: impl Fn(u64) -> Result<Vec<(K, V)>> + Send + 'static,
    ) -> Result<Self> {
        if max_lag == 0 {
            return Err("zero subscription lag limit".into());
        }
        let revision = head()?;
        let rows = validated(query(revision)?)?;
        Ok(Self {
            head: Box::new(head),
            floor: Box::new(floor),
            query: Box::new(query),
            revision,
            rows,
            max_lag,
            initial: true,
            stale: false,
        })
    }

    /// Last evaluated revision, including commits that did not change the page.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Repin to the latest visible revision. The next event is a complete page.
    pub fn resync(&mut self) -> Result<()> {
        let revision = (self.head)()?;
        let rows = validated((self.query)(revision)?)?;
        self.revision = revision;
        self.rows = rows;
        self.initial = true;
        self.stale = false;
        Ok(())
    }

    /// Return the next changed revision, skipping unchanged pages. A failed
    /// query leaves the cursor immediately before the failed revision.
    pub fn try_next(&mut self) -> Result<Option<Event<K, V>>> {
        if self.initial {
            self.initial = false;
            return Ok(Some(Event::Initial {
                revision: self.revision,
                rows: self.rows.clone(),
            }));
        }
        if self.stale {
            return Ok(None);
        }
        let head = (self.head)()?;
        if head.saturating_sub(self.revision) > self.max_lag {
            return Ok(Some(self.lapse()));
        }
        while self.revision < head {
            let revision = self.revision + 1;
            let rows = match (self.query)(revision) {
                Err(_) if (self.floor)().is_ok_and(|floor| revision < floor) => {
                    return Ok(Some(self.lapse()));
                }
                rows => validated(rows?)?,
            };
            let changes = diff(&self.rows, &rows);
            self.revision = revision;
            self.rows = rows;
            if !changes.is_empty() {
                return Ok(Some(Event::Delta { revision, changes }));
            }
        }
        Ok(None)
    }

    fn lapse(&mut self) -> Event<K, V> {
        self.rows.clear();
        self.stale = true;
        Event::ResyncRequired
    }
}

fn diff<'a, K: Eq + Hash + Clone, V: PartialEq + Clone>(
    old: &'a [(K, V)],
    new: &'a [(K, V)],
) -> Vec<RowChange<K, V>> {
    let desired: HashSet<_> = new.iter().map(|(key, _)| key).collect();
    let mut changes = Vec::new();
    let mut work: Vec<_> = old.iter().collect();
    for position in (0..old.len()).rev() {
        let (key, _) = work[position];
        if !desired.contains(key) {
            changes.push(RowChange::Removed {
                position,
                key: key.clone(),
            });
            work.remove(position);
        }
    }
    for (position, row) in new.iter().enumerate() {
        let (key, value) = row;
        let Some(offset) = work[position..].iter().position(|(id, _)| id == key) else {
            changes.push(RowChange::Added {
                position,
                key: key.clone(),
                value: value.clone(),
            });
            work.insert(position, row);
            continue;
        };
        if offset > 0 {
            let from = position + offset;
            let item = work.remove(from);
            work.insert(position, item);
            changes.push(RowChange::Moved {
                from,
                to: position,
                key: key.clone(),
            });
        }
        if &work[position].1 != value {
            changes.push(RowChange::Changed {
                position,
                key: key.clone(),
                value: value.clone(),
            });
        }
    }
    changes
}

impl Database {
    /// Observe committed writes without requiring an explicit peer sync.
    pub fn subscribe<K: Eq + Hash + Clone, V: PartialEq + Clone>(
        &self,
        max_lag: u64,
        query: impl Fn(&Snapshot) -> Result<Vec<(K, V)>> + Send + 'static,
    ) -> Result<Subscription<K, V>> {
        let peer = self.peer(0)?;
        let (current, source) = (peer.clone(), peer.clone());
        Subscription::new(
            max_lag,
            move || current.sync(),
            move || source.floor(),
            move |r| query(&peer.snapshot_at(r)?),
        )
    }
}
impl Peer {
    /// Observe revisions made visible by sync.
    pub fn subscribe<K: Eq + Hash + Clone, V: PartialEq + Clone>(
        &self,
        max_lag: u64,
        query: impl Fn(&Snapshot) -> Result<Vec<(K, V)>> + Send + 'static,
    ) -> Result<Subscription<K, V>> {
        let peer = self.clone();
        let (current, source) = (peer.clone(), peer.clone());
        Subscription::new(
            max_lag,
            move || Ok(current.snapshot().revision()),
            move || source.floor(),
            move |r| query(&peer.snapshot_at(r)?),
        )
    }
}
impl RemotePeer {
    /// Observe revisions installed by sync, reconnect or the replication worker.
    pub fn subscribe<K: Eq + Hash + Clone, V: PartialEq + Clone>(
        &self,
        max_lag: u64,
        query: impl Fn(&RemoteSnapshot) -> Result<Vec<(K, V)>> + Send + 'static,
    ) -> Result<Subscription<K, V>> {
        let peer = self.clone();
        let current = peer.clone();
        Subscription::new(
            max_lag,
            move || Ok(current.snapshot().revision()),
            || Ok(0),
            move |r| query(&peer.snapshot_at(r)?),
        )
    }
}
