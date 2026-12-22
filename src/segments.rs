//! Content-addressed files and a read-only transport for trusted loopback peers.
use crate::Result;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

mod pack;
mod wire;
pub(crate) use pack::Batch;
pub use pack::Compaction;
pub use wire::SegmentServer;
pub(crate) use wire::{Client, Frame};

pub(crate) type Hash = [u8; 32];
pub(crate) trait Blocks: Send + Sync {
    fn get(&self, key: Hash) -> Result<Vec<u8>>;
    fn put(&self, data: &[u8]) -> Result<Hash>;
}

const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Create,
    Write,
    Sync,
    Rename,
    SyncDir,
}

#[cfg(test)]
use crate::suite::disk::allow;
#[cfg(not(test))]
fn allow(_: Step, _: &Path) -> Result<bool> {
    Ok(true)
}

fn digest(data: &[u8]) -> Hash {
    Sha256::digest(data).into()
}

fn check(data: &[u8], key: Hash) -> Result<()> {
    if digest(data) != key {
        return Err("segment checksum mismatch".into());
    }
    Ok(())
}

fn bounded(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > max {
        return Err("oversized segment".into());
    }
    Ok(buf)
}

// Never expose a partial segment or publish a torn manifest.
fn replace(path: &Path, data: &[u8]) -> Result<()> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    allow(Step::Create, path)?;
    let (tmp, mut file) = loop {
        let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let p = path.with_file_name(format!(".partial-{}-{seq}", std::process::id()));
        match File::create_new(&p) {
            Ok(f) => break (p, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| {
        allow(Step::Write, path)?;
        file.write_all(data)?;
        if allow(Step::Sync, path)? {
            file.sync_all()?;
        }
        drop(file);
        allow(Step::Rename, path)?;
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if allow(Step::SyncDir, path)? {
            File::open(path.parent().unwrap())?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(crate) struct Disk {
    root: PathBuf,
    pub(crate) packs: bool,
}
impl Disk {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        fs::create_dir_all(path.join("blocks"))?;
        Ok(Self {
            root: path.to_owned(),
            packs: true,
        })
    }

    pub(crate) fn claim(&self, role: &str) -> Result<File> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("store.lock"))?;
        lock.try_lock()?;
        let marker = self.root.join("ROLE");
        if marker.try_exists()? {
            if bounded(&marker, 32)? != role.as_bytes() {
                return Err("incompatible segment directory role".into());
            }
        } else {
            if self.root.join("HEAD").try_exists()?
                || fs::read_dir(self.root.join("blocks"))?.next().is_some()
            {
                return Err("refusing to claim existing unmarked segment data".into());
            }
            replace(&marker, role.as_bytes())?;
        }
        Ok(lock)
    }

    fn path(&self, key: Hash) -> PathBuf {
        self.root
            .join("blocks")
            .join(format!("{:x}", sha2::digest::Output::<Sha256>::from(key)))
    }

    pub(crate) fn head(&self) -> Result<Vec<u8>> {
        let mut head = bounded(&self.root.join("HEAD"), MAX_BYTES + 32)?;
        let n = head.len().checked_sub(32).ok_or("truncated manifest")?;
        check(&head[..n], head[n..].try_into()?)?;
        head.truncate(n);
        Ok(head)
    }

    pub(crate) fn publish(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_BYTES {
            return Err("manifest too large".into());
        }
        let mut head = bytes.to_vec();
        head.extend(digest(bytes));
        replace(&self.root.join("HEAD"), &head)
    }
}

impl Blocks for Disk {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        let bytes = match bounded(&self.path(key), MAX_BYTES) {
            Err(e)
                if self.packs
                    && e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                return self.packed(key);
            }
            other => other?,
        };
        check(&bytes, key)?;
        Ok(bytes)
    }

    fn put(&self, data: &[u8]) -> Result<Hash> {
        if data.len() > MAX_BYTES {
            return Err("segment too large".into());
        }
        let key = digest(data);
        if self.get(key).is_err() {
            replace(&self.path(key), data)?;
        }
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Result<Self> {
            let nonce = getrandom::u64().map_err(|_| "no randomness")?;
            let dir = std::env::temp_dir().join(format!("segments-{nonce}"));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn corrupt_files_are_rejected_and_can_be_repaired() -> Result<()> {
        let root = Scratch::new()?;
        let disk = Disk::open(&root.0)?;
        let data = b"immutable page";
        let key = disk.put(data)?;
        disk.publish(b"v1")?;
        fs::write(disk.path(key), b"bad page")?;
        fs::write(root.0.join("HEAD"), [0u8; 33])?;
        assert!(disk.get(key).is_err());
        assert!(disk.head().is_err());
        assert_eq!(disk.put(data)?, key);
        assert_eq!(disk.get(key)?, data);
        disk.publish(b"v2")?;
        assert_eq!(disk.head()?, b"v2");
        Ok(())
    }

    #[test]
    fn verified_cache_survives_server_shutdown() -> Result<()> {
        let origin = Scratch::new()?;
        let cache = Scratch::new()?;
        let disk = Disk::open(&origin.0)?;
        let key = disk.put(b"read me")?;
        let cold = disk.put(b"not fetched")?;
        disk.publish(b"revision one")?;
        let server = SegmentServer::start(&origin.0)?;
        let addr = server.addr();
        let client = Client::open(addr, &cache.0, 1024)?;
        client.save_head(&client.head()?)?;
        assert_eq!(client.get(key)?, b"read me");
        assert_eq!(client.fetches(), 1);
        drop(client);
        let cached = Disk::open(&cache.0)?;
        fs::write(cached.path(key), b"broken")?;
        let client = Client::open(addr, &cache.0, 0)?;
        client.set_online(false);
        assert!(client.get(key).is_err());
        client.set_online(true);
        assert_eq!(client.get(key)?, b"read me");
        assert_eq!(client.fetches(), 1);
        drop(server);
        drop(client);
        let client = Client::open(addr, &cache.0, 0)?;
        client.set_online(false);
        assert_eq!(client.cached_head()?, b"revision one");
        assert_eq!(client.get(key)?, b"read me");
        assert!(client.get(cold).is_err());
        assert_eq!(client.fetches(), 0);
        Ok(())
    }
}
