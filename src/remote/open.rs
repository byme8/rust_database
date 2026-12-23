use super::{RemotePeer, UPDATE_REQUIRED};
#[cfg(feature = "tls")]
use crate::Credentials;
use crate::{Builder, Result, manifest::Manifest, schema::Readable, segments::Client};
use std::{
    io::{Error, ErrorKind},
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

const NO_ADDRESS: ([u8; 4], u16) = ([127, 0, 0, 1], 0);

impl Builder {
    pub fn connect(self, addr: SocketAddr, cache: impl AsRef<Path>) -> Result<RemotePeer> {
        let client = Client::open(addr, cache.as_ref(), self.cache)?;
        RemotePeer::online(client, self.readable()?)
    }

    #[cfg(feature = "tls")]
    pub fn connect_tls(
        self,
        addr: SocketAddr,
        cache: impl AsRef<Path>,
        credentials: Credentials,
    ) -> Result<RemotePeer> {
        let client = Client::secure(addr, cache.as_ref(), self.cache, credentials)?;
        RemotePeer::online(client, self.readable()?)
    }

    pub fn offline(self, cache: impl AsRef<Path>) -> Result<RemotePeer> {
        let client = Client::open(NO_ADDRESS.into(), cache.as_ref(), self.cache)?;
        RemotePeer::cached(client, self.readable()?)
    }

    fn readable(&self) -> Result<Vec<Readable>> {
        self.types.iter().map(|entry| (entry.readable)()).collect()
    }
}

impl RemotePeer {
    pub fn connect(addr: SocketAddr, path: &Path, bytes: usize) -> Result<Self> {
        Self::online(Client::open(addr, path, bytes)?, Vec::new())
    }

    #[cfg(feature = "tls")]
    pub fn connect_tls(
        addr: SocketAddr,
        path: &Path,
        bytes: usize,
        credentials: Credentials,
    ) -> Result<Self> {
        Self::online(Client::secure(addr, path, bytes, credentials)?, Vec::new())
    }

    pub fn offline(path: &Path, bytes: usize) -> Result<Self> {
        Self::cached(Client::open(NO_ADDRESS.into(), path, bytes)?, Vec::new())
    }

    fn cached(client: Client, types: Vec<Readable>) -> Result<Self> {
        client.set_online(false);
        let head = Manifest::decode(&client.cached_head()?)?;
        if !head.readable_by(&types) {
            return Err(UPDATE_REQUIRED.into());
        }
        Ok(Self::holding(client, head, types, false))
    }

    fn online(client: Client, types: Vec<Readable>) -> Result<Self> {
        let data = match client.head() {
            Err(error) if unreachable_server(&*error) => client.cached_head()?,
            fetched => fetched?,
        };
        let next = Manifest::decode(&data)?;
        let cached = match client.cached_head() {
            Ok(bytes) => Some(Manifest::decode(&bytes)?),
            Err(_) => None,
        };
        if let Some(cached) = &cached {
            cached.precedes(&next)?;
        }
        if next.readable_by(&types) {
            client.save_head(&data)?;
            return Ok(Self::holding(client, next, types, false));
        }
        match cached.filter(|cached| cached.readable_by(&types)) {
            Some(cached) => Ok(Self::holding(client, cached, types, true)),
            None => Err(UPDATE_REQUIRED.into()),
        }
    }

    fn holding(client: Client, head: Manifest, types: Vec<Readable>, outdated: bool) -> Self {
        Self {
            client: Arc::new(client),
            current: Arc::new(Mutex::new(head)),
            installing: Arc::default(),
            types: types.into(),
            outdated: Arc::new(AtomicBool::new(outdated)),
        }
    }
}

fn unreachable_server(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.downcast_ref::<Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::TimedOut
        )
    })
}
