use super::{
    beacon::{self, Beacon},
    creation::{create_atomically, discard_partial},
    lease::Shared,
};
use crate::Result;
use redb::Database;
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::Weak,
    thread,
    time::{Duration, Instant},
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(5);

pub(super) const SHRINKING: &str = ".shrinking";

pub(super) type Validate = Box<dyn Fn(&Database) -> Result<()> + Send + Sync>;

pub(super) struct Shareable {
    path: PathBuf,
    pub cache: usize,
    lock: File,
    beacon: Beacon,
}

impl Shareable {
    pub fn new(path: &Path, cache: usize, lock: File, owner: Weak<Shared>) -> Self {
        Self {
            path: path.to_owned(),
            cache,
            lock,
            beacon: Beacon::start(owner),
        }
    }

    pub fn lock_file(path: &Path) -> Result<File> {
        let mut name = path.file_name().ok_or("invalid database path")?.to_owned();
        name.push(".lock");
        Ok(File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_file_name(name))?)
    }

    pub fn wait_for_lock(&self) -> Result<()> {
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

    pub fn unlock(&self) {
        let _ = self.lock.unlock();
    }

    pub fn open(&self, validate: Option<&Validate>) -> Result<Database> {
        if fs::metadata(&self.path).map_or(0, |m| m.len()) == 0 {
            if validate.is_some() {
                return Err("database file disappeared".into());
            }
            create_atomically(&self.path)?;
        }
        discard_partial(&self.stored_at()?, SHRINKING)?;
        let db = Database::builder()
            .set_cache_size(self.cache)
            .open(&self.path)?;
        if let Some(validate) = validate {
            validate(&db)?;
        }
        Ok(db)
    }

    pub fn stored_at(&self) -> Result<PathBuf> {
        Ok(fs::canonicalize(&self.path)?)
    }
}
