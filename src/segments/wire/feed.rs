use super::{Client, Disk};
use crate::{
    Result,
    manifest::Manifest,
    segments::{check, digest},
    tree,
};
use std::{
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const PRUNED: u32 = u32::MAX;

pub(crate) enum Frame {
    Heartbeat,
    Commit(Vec<u8>),
    HistoryPruned,
}

/// Stream complete revision descriptors in order. Zero-length frames are heartbeats.
/// Bodies and index nodes remain lazy. Slow receivers time out and resume by revision.
pub(super) fn send(
    mut socket: crate::transport::Socket,
    disk: &Disk,
    stop: &AtomicBool,
    request: [u8; 33],
) -> Result<()> {
    let identity = u128::from_be_bytes(request[1..17].try_into()?);
    let mut cursor = u64::from_be_bytes(request[17..25].try_into()?);
    let mut sent = None;
    while !stop.load(Ordering::Acquire) {
        let bytes = disk.head()?;
        let head = Manifest::decode(&bytes)?;
        if head.identity != identity || cursor > head.revision {
            return Err("incompatible feed".into());
        }
        if sent.as_ref() == Some(&bytes) {
            socket.write_all(&[0; 4])?;
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        while cursor < head.revision.saturating_sub(1) {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            cursor += 1;
            let Some(record) = tree::lookup(disk, head.history, &cursor.to_be_bytes())? else {
                socket.write_all(&PRUNED.to_be_bytes())?;
                return Ok(());
            };
            write_frame(&mut socket, &record)?;
        }
        write_frame(&mut socket, &bytes)?;
        cursor = head.revision;
        sent = Some(bytes);
    }
    Ok(())
}

fn write_frame(socket: &mut crate::transport::Socket, bytes: &[u8]) -> Result<()> {
    socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
    socket.write_all(&digest(bytes))?;
    socket.write_all(bytes)?;
    Ok(())
}

impl Client {
    pub(crate) fn next_frame(
        &self,
        stream: &mut Option<crate::transport::Socket>,
        current: &Manifest,
    ) -> Result<Frame> {
        if !self.online() {
            return Err("peer offline".into());
        }
        if stream.is_none() {
            let mut socket = self.socket()?;
            let mut request = [0; 33];
            request[0] = 2;
            request[1..17].copy_from_slice(&current.identity.to_be_bytes());
            request[17..25].copy_from_slice(&current.revision.to_be_bytes());
            request[25..].copy_from_slice(&current.indexed.to_be_bytes());
            socket.write_all(&request)?;
            *stream = Some(socket);
        }
        let socket = stream.as_mut().unwrap();
        let mut size = [0; 4];
        socket.read_exact(&mut size)?;
        let len = match u32::from_be_bytes(size) {
            0 => return Ok(Frame::Heartbeat),
            PRUNED => return Ok(Frame::HistoryPruned),
            len => len as usize,
        };
        if len > crate::segments::MAX_BYTES {
            return Err("oversized revision descriptor".into());
        }
        let mut checksum = [0; 32];
        socket.read_exact(&mut checksum)?;
        let mut bytes = vec![0; len];
        socket.read_exact(&mut bytes)?;
        check(&bytes, checksum)?;
        if !self.online() {
            return Err("peer offline".into());
        }
        Ok(Frame::Commit(bytes))
    }
}
