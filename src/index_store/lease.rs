use super::shareable::{Shareable, Validate};
use crate::Result;
use redb::{Database, ReadTransaction, ReadableDatabase, WriteTransaction};
use std::{
    ops::Deref,
    path::Path,
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

const HANDOVER: Duration = Duration::from_millis(20);

#[derive(Default)]
struct State {
    db: Option<Arc<Database>>,
    users: usize,
    writers: usize,
    wanted: bool,
    alone: bool,
    released: Option<Instant>,
}

type CanWait = fn(&State) -> bool;

pub(super) struct Shared {
    file: Option<Shareable>,
    state: Mutex<State>,
    changed: Condvar,
    validate: OnceLock<Validate>,
}

pub(crate) struct Lease(Arc<Shared>);

impl Lease {
    #[cfg(test)]
    pub fn exclusive(db: Database) -> Self {
        Self(Arc::new(Shared {
            file: None,
            state: Mutex::new(State {
                db: Some(Arc::new(db)),
                ..State::default()
            }),
            changed: Condvar::new(),
            validate: OnceLock::new(),
        }))
    }

    pub fn shared(path: &Path, cache: usize) -> Result<Self> {
        let lock = Shareable::lock_file(path)?;
        let shared = Arc::new_cyclic(|owner| Shared {
            file: Some(Shareable::new(path, cache, lock, owner.clone())),
            state: Mutex::default(),
            changed: Condvar::new(),
            validate: OnceLock::new(),
        });
        Ok(Self(shared))
    }

    pub fn validate_on_reopen(&self, check: Validate) {
        let _ = self.0.validate.set(check);
    }

    pub fn begin_read(&self) -> Result<Held<ReadTransaction>> {
        let hold = Hold::new(&self.0, |s| s.writers == 0)?;
        let tx = hold.db().begin_read()?;
        Ok(Held { tx, _hold: hold })
    }

    pub fn begin_write(&self) -> Result<Held<WriteTransaction>> {
        let mut hold = Hold::new(&self.0, |_| true)?;
        let tx = hold.db().begin_write()?;
        hold.start_writing();
        Ok(Held { tx, _hold: hold })
    }

    pub fn file(&self) -> Result<&Shareable> {
        Ok(self.0.file.as_ref().ok_or("database without a file")?)
    }

    pub fn alone(&self) -> Result<Alone> {
        Ok(Alone {
            db: Some(self.0.take()?),
            owner: self.0.clone(),
        })
    }
}

impl Shared {
    pub(super) fn requested(&self) {
        let mut state = self.state.lock().unwrap();
        state.wanted = state.db.is_some();
        if state.users == 0 {
            self.release(&mut state);
        }
    }

    fn release(&self, state: &mut State) {
        let Some(file) = &self.file else { return };
        if state.wanted {
            state.db = None;
            state.wanted = false;
            state.released = Some(Instant::now());
            file.unlock();
            self.changed.notify_all();
        }
    }

    fn enter(&self, can_wait: CanWait) -> Result<Arc<Database>> {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, HANDOVER, |s| s.wanted && can_wait(s))
            .unwrap();
        let mut state = self
            .changed
            .wait_while(state, |s| s.alone && can_wait(s))
            .unwrap();
        let db = self.opened(&mut state)?;
        state.users += 1;
        Ok(db)
    }

    fn opened(&self, state: &mut State) -> Result<Arc<Database>> {
        if let Some(db) = &state.db {
            return Ok(db.clone());
        }
        let file = self.file.as_ref().ok_or("closed database")?;
        if let Some(released) = state.released.take() {
            thread::sleep(HANDOVER.saturating_sub(released.elapsed()));
        }
        file.wait_for_lock()?;
        match file.open(self.validate.get()) {
            Ok(db) => Ok(state.db.insert(Arc::new(db)).clone()),
            Err(error) => {
                file.unlock();
                Err(error)
            }
        }
    }

    fn leave(&self, writing: bool) {
        let mut state = self.state.lock().unwrap();
        state.users -= 1;
        state.writers -= usize::from(writing);
        if state.users == 0 {
            self.release(&mut state);
            self.changed.notify_all();
        }
    }

    fn take(&self) -> Result<Database> {
        let state = self.state.lock().unwrap();
        let mut state = self.changed.wait_while(state, |s| s.alone).unwrap();
        state.alone = true;
        let mut state = self.changed.wait_while(state, |s| s.users > 0).unwrap();
        let only = self.opened(&mut state).and_then(|db| {
            state.db = None;
            Arc::into_inner(db).ok_or_else(|| "database still in use".into())
        });
        if only.is_err() {
            state.alone = false;
            self.changed.notify_all();
        }
        only
    }

    fn give_back(&self, db: Option<Database>) {
        let mut state = self.state.lock().unwrap();
        state.db = db.map(Arc::new);
        if state.db.is_none()
            && let Some(file) = &self.file
        {
            state.released = Some(Instant::now());
            file.unlock();
        }
        state.alone = false;
        self.changed.notify_all();
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let close_before_unlocking = state.db.take();
        drop(close_before_unlocking);
    }
}

struct Hold {
    owner: Arc<Shared>,
    db: Option<Arc<Database>>,
    writing: bool,
}

impl Hold {
    fn new(owner: &Arc<Shared>, can_wait: CanWait) -> Result<Self> {
        Ok(Self {
            db: Some(owner.enter(can_wait)?),
            owner: owner.clone(),
            writing: false,
        })
    }
    fn start_writing(&mut self) {
        self.owner.state.lock().unwrap().writers += 1;
        self.owner.changed.notify_all();
        self.writing = true;
    }
    fn db(&self) -> &Database {
        self.db.as_ref().unwrap()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.db = None;
        self.owner.leave(self.writing);
    }
}

pub(crate) struct Held<T> {
    tx: T,
    _hold: Hold,
}

impl<T> Deref for Held<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.tx
    }
}

impl Held<WriteTransaction> {
    pub fn commit(self) -> Result<()> {
        Ok(self.tx.commit()?)
    }
}

pub(super) struct Alone {
    owner: Arc<Shared>,
    pub db: Option<Database>,
}

impl Alone {
    pub fn file(&self) -> Result<&Shareable> {
        Ok(self.owner.file.as_ref().ok_or("database without a file")?)
    }
}

impl Drop for Alone {
    fn drop(&mut self) {
        self.owner.give_back(self.db.take());
    }
}
