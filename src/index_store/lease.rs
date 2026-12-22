use super::{
    beacon::{self, Beacon},
    creation::create_atomically,
};
use crate::Result;
use redb::{Database, ReadTransaction, ReadableDatabase, WriteTransaction};
use std::{
    fs::{self, File, TryLockError},
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(5);
const HANDOVER: Duration = Duration::from_millis(20);

type Validate = Box<dyn Fn(&Database) -> Result<()> + Send + Sync>;

struct Shareable {
    path: PathBuf,
    cache: usize,
    lock: File,
    beacon: Beacon,
}

#[derive(Default)]
struct State {
    db: Option<Arc<Database>>,
    users: usize,
    writers: usize,
    wanted: bool,
    released: Option<Instant>,
}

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
        let mut name = path.file_name().ok_or("invalid database path")?.to_owned();
        name.push(".lock");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_file_name(name))?;
        let shared = Arc::new_cyclic(|owner| Shared {
            file: Some(Shareable {
                path: path.to_owned(),
                cache,
                lock,
                beacon: Beacon::start(owner.clone()),
            }),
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
        let hold = Hold::new(&self.0, |s| s.wanted && s.writers == 0)?;
        let tx = hold.db().begin_read()?;
        Ok(Held { tx, _hold: hold })
    }

    pub fn begin_write(&self) -> Result<Held<WriteTransaction>> {
        let mut hold = Hold::new(&self.0, |s| s.wanted)?;
        let tx = hold.db().begin_write()?;
        hold.start_writing();
        Ok(Held { tx, _hold: hold })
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
            let _ = file.lock.unlock();
            self.changed.notify_all();
        }
    }

    fn enter(&self, must_yield: fn(&mut State) -> bool) -> Result<Arc<Database>> {
        let state = self.state.lock().unwrap();
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, HANDOVER, must_yield)
            .unwrap();
        if state.db.is_none() {
            let file = self.file.as_ref().ok_or("closed database")?;
            if let Some(released) = state.released.take() {
                thread::sleep(HANDOVER.saturating_sub(released.elapsed()));
            }
            file.wait_for_lock()?;
            match file.open(self.validate.get()) {
                Ok(db) => state.db = Some(Arc::new(db)),
                Err(error) => {
                    let _ = file.lock.unlock();
                    return Err(error);
                }
            }
        }
        state.users += 1;
        Ok(state.db.clone().unwrap())
    }

    fn leave(&self, writing: bool) {
        let mut state = self.state.lock().unwrap();
        state.users -= 1;
        state.writers -= usize::from(writing);
        if state.users == 0 {
            self.release(&mut state);
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        let close_before_unlocking = state.db.take();
        drop(close_before_unlocking);
    }
}

impl Shareable {
    fn wait_for_lock(&self) -> Result<()> {
        let deadline = Instant::now() + BUSY_TIMEOUT;
        loop {
            match self.lock.try_lock() {
                Ok(()) => return self.beacon.advertise(&self.lock),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    beacon::signal(&self.lock);
                    thread::sleep(RETRY);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err("database busy in another instance".into());
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }

    fn open(&self, validate: Option<&Validate>) -> Result<Database> {
        if fs::metadata(&self.path).map_or(0, |m| m.len()) == 0 {
            if validate.is_some() {
                return Err("database file disappeared".into());
            }
            create_atomically(&self.path)?;
        }
        let db = Database::builder()
            .set_cache_size(self.cache)
            .open(&self.path)?;
        if let Some(validate) = validate {
            validate(&db)?;
        }
        Ok(db)
    }
}

struct Hold {
    owner: Arc<Shared>,
    db: Option<Arc<Database>>,
    writing: bool,
}

impl Hold {
    fn new(owner: &Arc<Shared>, must_yield: fn(&mut State) -> bool) -> Result<Self> {
        Ok(Self {
            db: Some(owner.enter(must_yield)?),
            owner: owner.clone(),
            writing: false,
        })
    }
    fn start_writing(&mut self) {
        self.owner.state.lock().unwrap().writers += 1;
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
