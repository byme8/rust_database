mod client;
#[cfg(feature = "tls")]
mod commands;
mod eviction;
mod feed;
#[cfg(not(feature = "tls"))]
mod plain;
use super::{Blocks, Disk, digest};
use crate::{Result, transport::Socket};
pub(crate) use client::Client;
#[cfg(feature = "tls")]
use commands::Secure;
pub(crate) use feed::Frame;
#[cfg(not(feature = "tls"))]
use plain::Secure;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
const TIMEOUT: Duration = Duration::from_secs(2);
const LOCAL: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

fn permitted(addr: SocketAddr, encrypted: bool) -> Result<()> {
    if !encrypted && !addr.ip().is_loopback() {
        return Err("connections to other machines require TLS".into());
    }
    Ok(())
}

fn configure(stream: &TcpStream) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_nodelay(true)?;
    Ok(())
}

fn serve(stream: TcpStream, disk: &Disk, stop: &AtomicBool, secure: Option<&Secure>) -> Result<()> {
    configure(&stream)?;
    let mut stream: Socket = match secure {
        Some(secure) => secure.accept(stream)?,
        None => Box::new(stream),
    };
    let mut request = [0; 33];
    stream.read_exact(&mut request)?;
    let result = match (request[0], secure) {
        (3, Some(secure)) => return secure.respond(stream, request),
        (2, _) => return feed::send(stream, disk, stop, request),
        (0, _) => disk.head(),
        (1, _) => disk.get(request[1..].try_into()?),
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
        Self::listen(LOCAL, path, None)
    }
    fn listen(bind: SocketAddr, path: &Path, secure: Option<Arc<Secure>>) -> Result<Self> {
        let disk = Disk::open(path)?;
        let listener = TcpListener::bind(bind)?;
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
                            let secure = secure.clone();
                            clients.push(thread::spawn(move || {
                                let _ = serve(stream, &disk, &stop, secure.as_deref());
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
        let mut wake = self.addr;
        if wake.ip().is_unspecified() {
            wake.set_ip(match wake {
                SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            });
        }
        let _ = TcpStream::connect_timeout(&wake, TIMEOUT);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
