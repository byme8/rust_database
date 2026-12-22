//! Managed workers for publishing and following immutable database revisions.
use crate::{Database, RemotePeer, Result};
use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Default)]
struct Progress {
    revision: u64,
    error: Option<String>,
    stopped: bool,
}

/// Keep the handle alive while publication or synchronization is required.
/// Transient errors are retried. Drop wakes and joins the worker.
#[must_use]
pub struct ReplicationWorker {
    state: Arc<(Mutex<Progress>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl ReplicationWorker {
    fn spawn(
        initial: u64,
        streaming: bool,
        interval: Duration,
        mut tick: impl FnMut() -> Result<u64> + Send + 'static,
    ) -> Result<Self> {
        if interval.is_zero() {
            return Err("zero polling interval".into());
        }
        let state = Arc::new((
            Mutex::new(Progress {
                revision: initial,
                ..Progress::default()
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        let thread = thread::Builder::new()
            .name("database-sync".into())
            .spawn(move || {
                let (lock, signal) = &*shared;
                loop {
                    let result = tick();
                    let mut p = lock.lock().unwrap();
                    match result {
                        Ok(revision) => {
                            p.revision = revision;
                            p.error = None;
                        }
                        Err(e) => p.error = Some(e.to_string()),
                    }
                    signal.notify_all();
                    if p.stopped {
                        return;
                    }
                    if streaming && p.error.is_none() {
                        continue;
                    }
                    let (p, _) = signal
                        .wait_timeout_while(p, interval, |p| !p.stopped)
                        .unwrap();
                    if p.stopped {
                        return;
                    }
                }
            })?;
        Ok(Self {
            state,
            thread: Some(thread),
        })
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.0.lock().unwrap().error.clone()
    }

    /// Return the observed revision once at least the requested revision is visible.
    pub fn wait_until(&self, revision: u64, timeout: Duration) -> Result<u64> {
        let (lock, signal) = &*self.state;
        let (progress, _) = signal
            .wait_timeout_while(lock.lock().unwrap(), timeout, |p| p.revision < revision)
            .unwrap();
        if progress.revision < revision {
            return Err(format!(
                "timed out at revision {} waiting for {}: {}",
                progress.revision,
                revision,
                progress.error.as_deref().unwrap_or("not yet published")
            )
            .into());
        }
        Ok(progress.revision)
    }
}

impl Drop for ReplicationWorker {
    fn drop(&mut self) {
        self.state.0.lock().unwrap().stopped = true;
        self.state.1.notify_all();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

impl Database {
    /// Install a checkpoint, then publish subsequent transactions in the background.
    pub fn publish_in_background(
        &self,
        path: impl AsRef<Path>,
        interval: Duration,
    ) -> Result<ReplicationWorker> {
        if interval.is_zero() {
            return Err("zero polling interval".into());
        }
        let path = path.as_ref().to_owned();
        let mut published = self.checkpoint(&path)?;
        let db = Self(self.0.clone(), self.1.clone());
        ReplicationWorker::spawn(published, false, interval, move || {
            if db.0.revision()? > published {
                published = db.publish(&path)?;
            }
            Ok(published)
        })
    }
}

impl RemotePeer {
    /// Follow ordered commit descriptors over TCP. The interval controls retry delay.
    pub fn follow(&self, interval: Duration) -> Result<ReplicationWorker> {
        let peer = self.clone();
        let mut socket = None;
        ReplicationWorker::spawn(self.snapshot().revision(), true, interval, move || {
            let result = peer.receive(&mut socket);
            if result.is_err() && !peer.update_required() {
                socket = None;
            }
            result
        })
    }
}
