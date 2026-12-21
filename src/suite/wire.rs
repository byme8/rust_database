use super::{Scratch, Storage, open};
use crate::{RemotePeer, Result, SegmentServer};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    thread,
};

fn frame(data: &[u8]) -> Vec<u8> {
    let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
    bytes.extend(Sha256::digest(data));
    bytes.extend(data);
    bytes
}

fn reply_once(bytes: Vec<u8>) -> Result<SocketAddr> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read_exact(&mut [0; 33]);
            let _ = stream.write_all(&bytes);
        }
    });
    Ok(addr)
}

#[test]
fn malformed_server_replies_are_rejected_without_touching_the_cache() -> Result<()> {
    let files = Scratch::new()?;
    let (path, cache) = (files.0.join("segments"), files.0.join("peer"));
    let db = open(&Storage::default())?;
    db.insert(1, 0, b"kept")?;
    db.checkpoint(&path)?;
    {
        let server = SegmentServer::start(&path)?;
        let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
        assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"kept");
    }
    let mut head = std::fs::read(path.join("HEAD"))?;
    head.truncate(head.len() - 32);
    let good = frame(&head);
    let mut bad_checksum = good.clone();
    bad_checksum[4] ^= 1;
    let mut replies = vec![
        vec![],
        u32::MAX.to_be_bytes().to_vec(),
        (64_u32 << 20).to_be_bytes().to_vec(),
        frame(b""),
        frame(b"not a manifest"),
        bad_checksum,
    ];
    replies.extend((1..good.len()).step_by(7).map(|n| good[..n].to_vec()));
    for reply in replies {
        let addr = reply_once(reply.clone())?;
        assert!(
            RemotePeer::connect(addr, &cache, 0).is_err(),
            "accepted {} bytes",
            reply.len()
        );
        let offline = RemotePeer::offline(&cache, 0)?;
        assert_eq!(offline.snapshot().get(1)?.unwrap().body, b"kept");
    }
    assert!(RemotePeer::connect(reply_once(good)?, &cache, 0).is_ok());
    Ok(())
}

#[test]
fn malformed_requests_do_not_stop_the_server() -> Result<()> {
    let files = Scratch::new()?;
    let path = files.0.join("segments");
    let db = open(&Storage::default())?;
    db.insert(1, 0, b"alive")?;
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let mut requests = vec![vec![], vec![0; 5], vec![1; 33], vec![2; 33], vec![255; 33]];
    requests.push(vec![0; 4000]);
    for request in requests {
        let mut stream = TcpStream::connect(server.addr())?;
        let _ = stream.write_all(&request);
    }
    let peer = RemotePeer::connect(server.addr(), &files.0.join("peer"), 0)?;
    assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"alive");
    Ok(())
}
