use super::lease::Shared;
use crate::Result;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const CONNECT: Duration = Duration::from_millis(50);

pub(super) struct Beacon {
    port: u16,
    stopped: Arc<AtomicBool>,
}

fn address(port: u16) -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port).into()
}

impl Beacon {
    pub fn start(owner: Weak<Shared>) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let port = Self::listen(owner, stopped.clone()).unwrap_or(0);
        Self { port, stopped }
    }

    fn listen(owner: Weak<Shared>, stopped: Arc<AtomicBool>) -> Result<u16> {
        let listener = TcpListener::bind(address(0))?;
        let port = listener.local_addr()?.port();
        thread::Builder::new()
            .name("database-lease".into())
            .spawn(move || {
                for request in listener.incoming() {
                    if stopped.load(Ordering::Acquire) {
                        return;
                    }
                    if request.is_ok()
                        && let Some(owner) = owner.upgrade()
                    {
                        owner.requested();
                    }
                }
            })?;
        Ok(port)
    }

    pub fn advertise(&self, mut lock: &File) -> Result<()> {
        lock.rewind()?;
        lock.write_all(&self.port.to_be_bytes())?;
        Ok(())
    }
}

impl Drop for Beacon {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if self.port != 0 {
            let _ = TcpStream::connect_timeout(&address(self.port), CONNECT);
        }
    }
}

pub(super) fn signal(mut lock: &File) {
    let mut port = [0; 2];
    if lock.rewind().is_ok() && lock.read_exact(&mut port).is_ok() {
        let port = u16::from_be_bytes(port);
        if port != 0 {
            let _ = TcpStream::connect_timeout(&address(port), CONNECT);
        }
    }
}
