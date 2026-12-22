#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, PublishedSnapshot, RemotePeer, Result, SegmentServer};
use std::fs;

#[test]
fn mirror_survives_interruption_eviction_and_server_shutdown() -> Result<()> {
    let files = Fixture::new()?;
    let source = files.0.join("published");
    let cache = files.0.join("cache");
    let copy = files.0.join("mirror");
    let db = Database::open(files.0.join("db"), 1 << 20)?;
    db.insert(1, 1, b"one")?;
    db.checkpoint(&source)?;
    let server = SegmentServer::start(&source)?;
    let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
    assert_eq!(peer.mirror(&copy)?, 1);
    let pinned = PublishedSnapshot::open_local(&copy, 0)?;
    db.update(1, 1, 2, b"two")?;
    db.insert(2, 2, b"new")?;
    db.delete(1, 2)?;
    db.checkpoint(&source)?;
    peer.sync()?;
    peer.trim_disk_cache(0)?;
    // Warm the new history tree but leave bodies cold. The offline copy
    // must stop partway through and keep the previous manifest visible.
    peer.snapshot_at(2)?.ids(2, None, 10)?;
    let before = fs::read_dir(copy.join("blocks"))?.count();
    peer.set_online(false);
    assert!(peer.mirror(&copy).is_err());
    let partial = fs::read_dir(copy.join("blocks"))?.count();
    assert!(partial > before);
    assert_eq!(PublishedSnapshot::open_local(&copy, 0)?.revision(), 1);
    peer.trim_disk_cache(0)?;
    drop(peer);
    let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
    assert_eq!(peer.mirror(&copy)?, 4);
    assert_eq!(
        peer.fetches(),
        fs::read_dir(copy.join("blocks"))?.count() - partial
    );
    assert_eq!(pinned.get(1)?.unwrap().body, b"one");
    peer.trim_disk_cache(0)?;
    drop(server);
    let fetched = peer.fetches();
    assert_eq!(peer.mirror(&copy)?, 4);
    assert_eq!(peer.fetches(), fetched);
    drop(peer);
    let offline = PublishedSnapshot::open_local(&copy, 0)?;
    assert_eq!(offline.ids(2, None, 10)?, [2]);
    assert!(offline.get(1)?.is_none());
    assert_eq!(offline.get(2)?.unwrap().body, b"new");
    let earlier = offline.snapshot_at(3)?;
    assert_eq!(earlier.ids(2, None, 10)?, [1, 2]);
    assert_eq!(earlier.snapshot_at(2)?.get(1)?.unwrap().body, b"two");
    assert_eq!(earlier.snapshot_at(1)?.get(1)?.unwrap().body, b"one");
    Ok(())
}

#[test]
fn mirror_checks_existing_blocks_and_rejects_foreign_sources() -> Result<()> {
    let files = Fixture::new()?;
    let copy = files.0.join("mirror");
    let source = files.0.join("published");
    let db = Database::open(files.0.join("db"), 1 << 20)?;
    db.checkpoint(&source)?;
    for id in 1..=35 {
        db.insert(id, 1, &id.to_be_bytes())?;
    }
    db.publish(&source)?;
    let server = SegmentServer::start(&source)?;
    let cache = files.0.join("cache");
    let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
    assert!(peer.mirror(&source).is_err());
    assert!(peer.mirror(&cache).is_err());
    assert_eq!(peer.mirror(&copy)?, 35);
    let block = fs::read_dir(copy.join("blocks"))?.next().unwrap()?.path();
    fs::write(&block, b"damaged")?;
    peer.trim_disk_cache(0)?;
    peer.set_online(false);
    assert!(peer.mirror(&copy).is_err());
    peer.set_online(true);
    let initial = peer.fetches();
    peer.mirror(&copy)?;
    assert_eq!(peer.fetches() - initial, 1);
    let other = Database::open(files.0.join("db2"), 1 << 20)?;
    let source2 = files.0.join("published2");
    other.publish(&source2)?;
    let server2 = SegmentServer::start(&source2)?;
    let peer2 = RemotePeer::connect(server2.addr(), &files.0.join("cache2"), 0)?;
    assert!(peer2.mirror(&copy).is_err());
    let latest = PublishedSnapshot::open_local(&copy, 0)?;
    assert_eq!(latest.snapshot_at(0)?.revision(), 0);
    for id in 1..=35 {
        let v = latest.snapshot_at(id)?;
        assert_eq!(v.get(id)?.unwrap().body, id.to_be_bytes());
        assert_eq!(v.ids(1, None, 100)?.len(), id as usize);
    }
    Ok(())
}
