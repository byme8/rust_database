use super::{Client, LOCAL, SegmentServer};
use crate::{
    Credentials, Database, MAX_RECORD, Receipt, Result, Transaction,
    manifest::Manifest,
    segments::Disk,
    transport::{ServerTls, Socket},
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::Mutex,
};

type Handler = Box<dyn Fn(u128, u128, &[u8]) -> Result<Receipt<Vec<u8>>> + Send + Sync>;

pub(super) struct Secure {
    tls: ServerTls,
    handler: Option<Handler>,
}

impl Secure {
    pub fn accept(&self, stream: TcpStream) -> Result<Socket> {
        self.tls.accept(stream)
    }

    pub fn respond(&self, socket: Socket, header: [u8; 33]) -> Result<()> {
        respond(socket, header, self.handler.as_ref().ok_or("read only")?)
    }
}

impl SegmentServer {
    pub fn start_tls(path: &Path, credentials: Credentials) -> Result<Self> {
        Self::start_tls_on(LOCAL, path, credentials)
    }
    pub fn start_tls_on(bind: SocketAddr, path: &Path, credentials: Credentials) -> Result<Self> {
        let secure = Secure {
            tls: credentials.server()?,
            handler: None,
        };
        Self::listen(bind, path, Some(secure.into()))
    }
    /// Every certificate accepted by this listener has full read and command access.
    pub fn writer(
        path: &Path,
        credentials: Credentials,
        db: Database,
        apply: impl Fn(&mut Transaction<'_>, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::writer_on(LOCAL, path, credentials, db, apply)
    }
    pub fn writer_on(
        bind: SocketAddr,
        path: &Path,
        credentials: Credentials,
        db: Database,
        apply: impl Fn(&mut Transaction<'_>, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let tls = credentials.server()?;
        db.checkpoint(path)?;
        let identity = Manifest::decode(&Disk::open(path)?.head()?)?.identity;
        let dir = path.to_owned();
        let lock = Mutex::new(());
        let handler: Handler = Box::new(move |source, id, body| {
            if source != identity {
                return Err("foreign database".into());
            }
            let _guard = lock.lock().map_err(|_| "writer unavailable")?;
            let receipt = db.transaction_once(id, body, |tx| apply(tx, body))?;
            db.publish(&dir)?;
            Ok(receipt)
        });
        let secure = Secure {
            tls,
            handler: Some(handler),
        };
        Self::listen(bind, path, Some(secure.into()))
    }
}
fn read_body(s: &mut Socket) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    s.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len > MAX_RECORD {
        return Err("oversized command".into());
    }
    let mut body = vec![0; len];
    s.read_exact(&mut body)?;
    Ok(body)
}
fn respond(mut socket: Socket, header: [u8; 33], handler: &Handler) -> Result<()> {
    let identity = u128::from_be_bytes(header[1..17].try_into()?);
    let id = u128::from_be_bytes(header[17..].try_into()?);
    let command = read_body(&mut socket)?;
    match handler(identity, id, &command) {
        Ok(r) => {
            socket.write_all(&[u8::from(r.replayed)])?;
            socket.write_all(&r.revision.to_be_bytes())?;
            socket.write_all(&(r.value.len() as u32).to_be_bytes())?;
            socket.write_all(&r.value)?;
        }
        Err(_) => socket.write_all(&[2])?,
    }
    socket.flush()?;
    Ok(())
}
impl Client {
    pub(crate) fn secure(
        addr: SocketAddr,
        path: &Path,
        bytes: usize,
        credentials: Credentials,
    ) -> Result<Self> {
        Self::open_with(addr, path, bytes, Some(credentials.client()?))
    }
    pub(crate) fn submit(&self, identity: u128, id: u128, body: &[u8]) -> Result<Receipt<Vec<u8>>> {
        if self.tls.is_none() || body.len() > MAX_RECORD {
            return Err("TLS required and commands limited to 1 MiB".into());
        }
        let mut socket = self.socket()?;
        socket.write_all(&[3])?;
        socket.write_all(&identity.to_be_bytes())?;
        socket.write_all(&id.to_be_bytes())?;
        socket.write_all(&(body.len() as u32).to_be_bytes())?;
        socket.write_all(body)?;
        let mut status = [0];
        socket.read_exact(&mut status)?;
        if status[0] > 1 {
            return Err("command or publication failed, retry with the same request ID".into());
        }
        let mut revision = [0; 8];
        socket.read_exact(&mut revision)?;
        Ok(Receipt {
            revision: u64::from_be_bytes(revision),
            replayed: status[0] == 1,
            value: read_body(&mut socket)?,
        })
    }
}
