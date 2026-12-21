use super::{
    NODE, Scratch, Storage, TAG,
    disk::SimulatedDisk,
    model::{self, State, Write},
    open,
};
use crate::{
    Entity, RemotePeer, Result, SegmentServer,
    discussion::{Author, Message, Thread, ThreadLink},
    manifest::{Entry, Manifest},
    segments::{Blocks, Hash},
    tree,
};
use proptest::prelude::*;
use std::{collections::HashMap, fs, path::Path, sync::Mutex};

const IDS: [u64; 4] = [0, 1, 2, 3];

fn publish(path: &Path) -> Result<State> {
    let db = open(&Storage::default())?;
    let mut state = State::new();
    for id in IDS {
        let write = Write {
            collection: if id == 0 { TAG } else { NODE },
            id,
            tag: (id > 0).then_some(0),
            text: vec![id as u8; 9],
            ..Write::default()
        };
        state = model::apply(&state, std::slice::from_ref(&write))?.unwrap();
        model::commit(&db, &[write])?;
        if id == 1 {
            db.checkpoint(path)?;
        }
    }
    db.publish(path)?;
    Ok(state)
}

fn damaged(original: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let truncated = (0..original.len())
        .step_by(5)
        .map(|n| original[..n].to_vec());
    let flipped = (0..original.len()).step_by(3).map(|n| {
        let mut bytes = original.to_vec();
        bytes[n] ^= 1 << (n % 8);
        bytes
    });
    let extended = std::iter::once([original, b"x"].concat());
    truncated.chain(flipped).chain(extended)
}

// TEST_POINT: SQLite corrupt*.test damages every file and requires an error, not wrong rows.
#[test]
fn damaged_files_are_reported_and_healed_from_the_server() -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let (path, cache) = (files.0.join("segments"), files.0.join("peer"));
    let state = publish(&path)?;
    let server = SegmentServer::start(&path)?;
    let read = |peer: &RemotePeer| model::check(&peer.snapshot(), &state, &IDS, 1);
    read(&RemotePeer::connect(server.addr(), &cache, 0)?)?;
    read(&RemotePeer::offline(&cache, 0)?)?;

    let mut targets = vec![cache.join("HEAD")];
    for entry in fs::read_dir(cache.join("blocks"))? {
        targets.push(entry?.path());
    }
    assert!(targets.len() > 5);
    for target in &targets {
        let original = fs::read(target)?;
        for bytes in damaged(&original) {
            fs::write(target, bytes)?;
            let result = RemotePeer::offline(&cache, 0).and_then(|p| read(&p));
            assert!(result.is_err(), "damage to {target:?} went unnoticed");
        }
        fs::write(target, original)?;
    }
    for block in &targets[1..] {
        fs::write(block, b"damaged")?;
    }
    read(&RemotePeer::connect(server.addr(), &cache, 0)?)?;
    read(&RemotePeer::offline(&cache, 0)?)
}

#[test]
fn damaged_server_blocks_are_never_sent() -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let path = files.0.join("segments");
    let state = publish(&path)?;
    let server = SegmentServer::start(&path)?;
    for (n, entry) in fs::read_dir(path.join("blocks"))?.enumerate() {
        let block = entry?.path();
        let original = fs::read(&block)?;
        fs::write(&block, b"damaged")?;
        let cache = files.0.join(format!("peer-{n}"));
        let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
        let _ = model::check(&peer.snapshot(), &state, &IDS, 1);
        fs::write(&block, original)?;
        model::check(&peer.snapshot(), &state, &IDS, 1)?;
    }
    Ok(())
}

#[test]
#[ignore = "BROKEN: a damaged cached HEAD blocks connecting until it is deleted by hand"]
fn damaged_cached_head_does_not_stop_a_connected_peer() -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let (path, cache) = (files.0.join("segments"), files.0.join("peer"));
    publish(&path)?;
    let server = SegmentServer::start(&path)?;
    drop(RemotePeer::connect(server.addr(), &cache, 0)?);
    fs::write(cache.join("HEAD"), b"damaged")?;
    assert!(RemotePeer::connect(server.addr(), &cache, 0).is_ok());
    Ok(())
}

#[derive(Default)]
struct Forged {
    pages: Mutex<HashMap<Hash, Vec<u8>>>,
}

impl Blocks for Forged {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        let pages = self.pages.lock().unwrap();
        Ok(pages.get(&key).ok_or("missing page")?.clone())
    }
    fn put(&self, data: &[u8]) -> Result<Hash> {
        let mut pages = self.pages.lock().unwrap();
        let mut key = [0; 32];
        key[..8].copy_from_slice(&(pages.len() as u64).to_be_bytes());
        pages.insert(key, data.to_vec());
        Ok(key)
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn malformed_tree_pages_never_panic(
        edits in proptest::collection::vec((any::<usize>(), any::<usize>(), any::<u8>()), 1..6),
        key in any::<u16>(),
    ) {
        let store = Forged::default();
        let mut root = None;
        for i in 0_u16..70 {
            root = tree::set(&store, root, &i.to_be_bytes(), Some(&[1])).unwrap();
        }
        {
            let mut pages = store.pages.lock().unwrap();
            let mut keys: Vec<_> = pages.keys().copied().collect();
            keys.sort();
            keys.reverse();
            for (page, at, byte) in edits {
                let bytes = pages.get_mut(&keys[page % 4]).unwrap();
                let at = at % bytes.len();
                bytes[at] = byte;
            }
        }
        let key = (key % 80).to_be_bytes();
        let _ = tree::lookup(&store, root, &key);
        let _ = tree::scan(&store, root, b"", Some(&key), 100);
        let _ = tree::set(&store, root, &key, Some(&[2]));
        let _ = tree::set(&store, root, &key, None);
    }

    #[test]
    fn arbitrary_bytes_never_panic_a_decoder(
        header in proptest::collection::vec(0_u8..90, 0..4),
        tail in proptest::collection::vec(any::<u8>(), 0..120),
    ) {
        let bytes = [header, tail].concat();
        let _ = Manifest::decode(&bytes);
        let _ = bincode::deserialize::<Entry>(&bytes);
        let _ = Author::decode(&bytes);
        let _ = Thread::decode(&bytes);
        let _ = Message::decode(&bytes);
        let _ = ThreadLink::decode(&bytes);
    }
}
