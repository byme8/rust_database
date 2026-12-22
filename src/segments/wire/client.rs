use super::{TIMEOUT, configure, permitted};
use crate::{
    Result,
    cache::Cache,
    segments::{Blocks, Disk, Hash, MAX_BYTES, check},
    transport::{self, ClientTls, Socket},
};
use std::{
    fs::File,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

pub(crate) struct Client {
    pub(super) tls: Option<ClientTls>,
    pub(super) disk: Disk,
    _lock: File,
    addr: Mutex<SocketAddr>,
    cache: Mutex<Cache<Hash, Vec<u8>>>,
    online: AtomicBool,
    fetches: AtomicUsize,
}

impl Client {
    pub(crate) fn open(addr: SocketAddr, path: &Path, bytes: usize) -> Result<Self> {
        Self::open_with(addr, path, bytes, None)
    }
    pub(super) fn open_with(
        addr: SocketAddr,
        path: &Path,
        bytes: usize,
        tls: Option<ClientTls>,
    ) -> Result<Self> {
        permitted(addr, tls.is_some())?;
        let mut disk = Disk::open(path)?;
        disk.packs = false;
        let lock = disk.claim("peer")?;
        Ok(Self {
            tls,
            _lock: lock,
            addr: Mutex::new(addr),
            disk,
            cache: Mutex::new(Cache::new(bytes)),
            online: AtomicBool::new(true),
            fetches: AtomicUsize::new(0),
        })
    }
    pub(crate) fn reconnect(&self, addr: SocketAddr) -> Result<()> {
        permitted(addr, self.tls.is_some())?;
        *self.addr.lock().unwrap() = addr;
        self.set_online(true);
        Ok(())
    }
    pub(crate) fn online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }
    pub(crate) fn set_online(&self, value: bool) {
        self.online.store(value, Ordering::Release);
    }
    pub(crate) fn fetches(&self) -> usize {
        self.fetches.load(Ordering::Relaxed)
    }
    pub(crate) fn cached_head(&self) -> Result<Vec<u8>> {
        self.disk.head()
    }
    pub(crate) fn save_head(&self, data: &[u8]) -> Result<()> {
        self.disk.publish(data)
    }
    pub(crate) fn head(&self) -> Result<Vec<u8>> {
        self.request(None)
    }

    pub(super) fn socket(&self) -> Result<Socket> {
        if !self.online() {
            return Err("offline peer missing segment".into());
        }
        let stream = TcpStream::connect_timeout(&self.addr.lock().unwrap(), TIMEOUT)?;
        configure(&stream)?;
        transport::connect(stream, self.tls.as_ref())
    }
    fn request(&self, key: Option<Hash>) -> Result<Vec<u8>> {
        let mut stream = self.socket()?;
        let mut request = [0; 33];
        if let Some(hash) = key {
            request[0] = 1;
            request[1..].copy_from_slice(&hash);
        }
        stream.write_all(&request)?;
        let mut size = [0; 4];
        stream.read_exact(&mut size)?;
        let len = u32::from_be_bytes(size) as usize;
        if len > MAX_BYTES {
            return Err("missing or invalid remote segment".into());
        }
        let mut checksum = [0; 32];
        stream.read_exact(&mut checksum)?;
        let mut bytes = vec![0; len];
        stream.read_exact(&mut bytes)?;
        check(&bytes, checksum)?;
        if let Some(key) = key
            && checksum != key
        {
            return Err("unexpected segment identity".into());
        }
        Ok(bytes)
    }
}

impl Blocks for Client {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        if let Some(bytes) = self.cache.lock().unwrap().get(&key) {
            return Ok(bytes);
        }
        let data = match self.disk.get(key) {
            Ok(bytes) => bytes,
            Err(_) => {
                let bytes = self.request(Some(key))?;
                self.disk.put(&bytes)?;
                self.fetches.fetch_add(1, Ordering::Relaxed);
                bytes
            }
        };
        self.cache
            .lock()
            .unwrap()
            .insert(key, data.clone(), data.len());
        Ok(data)
    }
    fn put(&self, _: &[u8]) -> Result<Hash> {
        Err("read-only peer".into())
    }
}
