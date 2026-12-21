mod eviction;
mod feed;
use super::{Blocks, Disk, Hash, MAX_BYTES, check, digest};
use crate::{Result, cache::Cache};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
const TIMEOUT: Duration = Duration::from_secs(2);

fn configure(stream: &TcpStream) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_nodelay(true)?;
    Ok(())
}

fn serve(mut stream: TcpStream, disk: &Disk, stop: &AtomicBool) -> Result<()> {
    configure(&stream)?;
    let mut request = [0; 33];
    stream.read_exact(&mut request)?;
    let result = match request[0] {
        2 => return feed::send(stream, disk, stop, request),
        0 => disk.head(),
        1 => disk.get(request[1..].try_into()?),
        _ => return Err("unknown request".into()),
    };
    let Ok(data) = result else {
        stream.write_all(&u32::MAX.to_be_bytes())?;
        return Ok(());
    };
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(&digest(&data))?;
    stream.write_all(&data)?;
    Ok(())
}

/// A read-only local test server. Anyone on this host can read published data.
pub struct SegmentServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SegmentServer {
    pub fn start(path: &Path) -> Result<Self> {
        let disk = Disk::open(path)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::Builder::new()
            .name("segment-server".into())
            .spawn(move || {
                let disk = Arc::new(disk);
                let mut clients: Vec<JoinHandle<()>> = Vec::new();
                for request in listener.incoming() {
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    match request {
                        Ok(stream) => {
                            clients.retain(|worker| !worker.is_finished());
                            if clients.len() >= 64 {
                                continue;
                            }
                            let disk = disk.clone();
                            let stop = stopping.clone();
                            clients.push(thread::spawn(move || {
                                let _ = serve(stream, &disk, &stop);
                            }));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                stopping.store(true, Ordering::Release);
                for worker in clients {
                    let _ = worker.join();
                }
            })?;
        Ok(Self {
            addr,
            stop,
            worker: Some(worker),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for SegmentServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, TIMEOUT);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(crate) struct Client {
    _lock: std::fs::File,
    addr: Mutex<SocketAddr>,
    disk: Disk,
    cache: Mutex<Cache<Hash, Vec<u8>>>,
    online: AtomicBool,
    fetches: AtomicUsize,
}

impl Client {
    pub(crate) fn open(addr: SocketAddr, path: &Path, bytes: usize) -> Result<Self> {
        if !addr.ip().is_loopback() {
            return Err("only loopback addresses supported".into());
        }
        let mut disk = Disk::open(path)?;
        // Peer caches contain only loose blocks. Never enumerate them on a miss.
        disk.packs = false;
        let lock = disk.claim("peer")?;
        Ok(Self {
            _lock: lock,
            addr: Mutex::new(addr),
            disk,
            cache: Mutex::new(Cache::new(bytes)),
            online: AtomicBool::new(true),
            fetches: AtomicUsize::new(0),
        })
    }
    pub(crate) fn reconnect(&self, addr: SocketAddr) -> Result<()> {
        if !addr.ip().is_loopback() {
            return Err("only loopback addresses supported".into());
        }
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

    fn request(&self, key: Option<Hash>) -> Result<Vec<u8>> {
        if !self.online() {
            return Err("offline peer missing segment".into());
        }
        let mut stream = TcpStream::connect_timeout(&self.addr.lock().unwrap(), TIMEOUT)?;
        configure(&stream)?;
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
