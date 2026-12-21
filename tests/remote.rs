#[allow(dead_code)]
mod common;

use common::Fixture;
use rust_database::{Database, RemotePeer, Result, SegmentServer};

const CACHE: usize = 256 * 1024;
const A: u64 = 10;
const B: u64 = 20;

#[test]
fn independent_peers_merge_moves_before_pagination_and_keep_cold_snapshots() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("writer"), CACHE)?;
    let path = files.0.join("segments");
    let original = db.insert(7, A, b"draft")?;
    db.insert(2, A, b"two")?;
    db.insert(13, A, b"thirteen")?;
    let base = db.insert(15, B, b"fifteen")?;
    assert_eq!(db.checkpoint(&path)?, base);
    let server = SegmentServer::start(&path)?;
    let desktop = RemotePeer::connect(server.addr(), &files.0.join("desktop"), CACHE)?;
    let api = RemotePeer::connect(server.addr(), &files.0.join("api"), CACHE)?;
    let held = desktop.snapshot();
    assert_eq!(held.revision(), base);

    let moved = db.update(7, original, B, b"ready")?;
    let latest = db.insert(8, A, b"eight")?;
    assert_eq!(db.publish(&path)?, latest);
    assert_eq!(desktop.sync()?, latest);
    let tail = desktop.snapshot();
    assert_eq!(tail.ids(A, None, 2)?, [2, 8]);
    assert_eq!(tail.ids(A, Some(8), 2)?, [13]);
    assert_eq!(tail.ids(B, None, 2)?, [7, 15]);
    assert!(tail.ids(A, None, 0)?.is_empty());
    let task = tail.get(7)?.unwrap();
    assert_eq!((task.group, task.version), (B, moved));
    assert_eq!(task.body, b"ready");

    // No reads on either old view before consolidation.
    assert_eq!(db.checkpoint(&path)?, latest);
    assert_eq!(desktop.sync()?, latest);
    assert_eq!(api.snapshot().revision(), base);
    for old in [held, api.snapshot()] {
        assert_eq!(old.ids(A, None, 3)?, [2, 7, 13]);
        assert_eq!(old.ids(B, None, 3)?, [15]);
        assert!(old.get(8)?.is_none());
        let task = old.get(7)?.unwrap();
        assert_eq!((task.group, task.version), (A, original));
        assert_eq!(task.body, b"draft");
    }

    assert_eq!(api.sync()?, latest);
    for current in [desktop.snapshot(), api.snapshot()] {
        for group in [A, B] {
            assert_eq!(current.ids(group, None, 5)?, tail.ids(group, None, 5)?);
        }
        for id in [2, 7, 8, 13, 15] {
            assert_eq!(current.get(id)?, tail.get(id)?);
        }
    }
    Ok(())
}

#[test]
fn offline_restart_serves_only_covered_blocks_and_ids_do_not_warm_bodies() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("segments");
    let cache = files.0.join("peer");
    let revision = {
        let db = Database::open(files.0.join("writer"), CACHE)?;
        db.insert(1, A, b"read me")?;
        db.insert(2, A, &[42; 8192])?;
        db.checkpoint(&path)?
    };
    {
        let server = SegmentServer::start(&path)?;
        let peer = RemotePeer::connect(server.addr(), &cache, CACHE)?;
        let view = peer.snapshot();
        assert_eq!(view.ids(A, None, 10)?, [1, 2]);
        assert_eq!(view.get(1)?.unwrap().body, b"read me");
        assert!(view.get(99)?.is_none());
        let warm = peer.fetches();
        assert!(warm > 0);
        assert_eq!(view.get(1)?.unwrap().body, b"read me");
        assert_eq!(view.ids(A, None, 10)?, [1, 2]);
        assert_eq!(peer.fetches(), warm);
        peer.set_online(false);
        assert!(peer.sync().is_err());
        assert!(view.get(2).is_err());
        assert_eq!(peer.snapshot().revision(), revision);
    }
    let peer = RemotePeer::offline(&cache, CACHE)?;
    let view = peer.snapshot();
    assert_eq!(view.revision(), revision);
    assert_eq!(view.ids(A, None, 10)?, [1, 2]);
    assert_eq!(view.get(1)?.unwrap().body, b"read me");
    assert!(view.get(99)?.is_none());
    assert!(view.get(2).is_err());
    assert_eq!(peer.fetches(), 0);
    Ok(())
}

#[test]
fn foreign_source_cannot_replace_a_cached_snapshot_at_the_same_revision() -> Result<()> {
    let files = Fixture::new()?;
    let cache = files.0.join("peer");
    for name in ["first", "second"] {
        let db = Database::open(files.0.join(name), CACHE)?;
        db.insert(7, A, name.as_bytes())?;
        let path = files.0.join(format!("{name}.blocks"));
        db.checkpoint(&path)?;
        let server = SegmentServer::start(&path)?;
        let connected = RemotePeer::connect(server.addr(), &cache, CACHE);
        if name == "first" {
            assert_eq!(connected?.snapshot().get(7)?.unwrap().body, b"first");
        } else {
            assert!(connected.is_err());
        }
    }
    let peer = RemotePeer::offline(&cache, CACHE)?;
    assert_eq!(peer.snapshot().get(7)?.unwrap().body, b"first");
    Ok(())
}

#[test]
fn ordered_merge_across_leaf_splits_and_automatic_checkpoint() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("writer"), CACHE)?;
    let path = files.0.join("segments");
    for id in 0..70 {
        db.insert(id, A, &id.to_be_bytes())?;
    }
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let peer = RemotePeer::connect(server.addr(), &files.0.join("reader"), 1024)?;
    for id in 0..65 {
        db.update(id, id + 1, B, b"moved")?;
    }
    db.insert(u64::MAX, A, b"last")?;
    db.publish(&path)?;
    peer.sync()?;
    let tail = peer.snapshot();
    assert_eq!(tail.ids(A, None, 2)?, [65, 66]);
    assert_eq!(tail.ids(A, Some(69), 5)?, [u64::MAX]);
    assert_eq!(tail.ids(B, None, 128)?, (0..65).collect::<Vec<_>>());
    for id in 70..132 {
        db.insert(id, A, b"extra")?;
    }
    let end = db.publish(&path)?;
    peer.sync()?;
    let view = peer.snapshot();
    assert_eq!(view.indexed_revision(), end);
    assert_eq!(
        view.ids(A, None, 200)?,
        (65..132).chain([u64::MAX]).collect::<Vec<_>>()
    );
    assert_eq!(peer.snapshot_at(71)?.ids(B, None, 2)?, [0]);
    Ok(())
}

#[test]
fn disk_eviction_preserves_the_manifest_and_refetches_on_demand() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("writer"), CACHE)?;
    let path = files.0.join("segments");
    let cache = files.0.join("reader");
    let rev = db.insert(42, A, b"persistent")?;
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    assert!(RemotePeer::connect(server.addr(), &path, CACHE).is_err());
    let peer = RemotePeer::connect(server.addr(), &cache, 0)?;
    assert!(RemotePeer::offline(&cache, 0).is_err());
    assert!(db.publish(&cache).is_err());
    let old = peer.snapshot();
    assert_eq!(old.get(42)?.unwrap().body, b"persistent");
    let count = peer.fetches();
    assert_eq!(peer.trim_disk_cache(0)?, 0);
    peer.set_online(false);
    assert_eq!(old.revision(), rev);
    assert!(old.get(42).is_err());
    peer.set_online(true);
    assert_eq!(old.get(42)?.unwrap().body, b"persistent");
    assert!(peer.fetches() > count);
    Ok(())
}
