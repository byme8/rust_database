// The shared fixture also has an opener for the separate byte store.
#[allow(dead_code)]
mod common;

use common::Fixture;
use rust_database::{Database, Result};

const CACHE: usize = 256 * 1024;
const A: u64 = 10;
const B: u64 = 20;

#[test]
fn moving_a_task_updates_both_lists_at_one_revision() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    let original = db.insert(7, A, b"draft")?;
    db.insert(27, B, b"other")?;
    let desktop = db.peer(CACHE)?;
    let api = db.peer(CACHE)?;
    let held = desktop.snapshot();
    let moved = db.update(7, original, B, b"ready")?;
    assert_eq!(desktop.sync()?, moved);

    let current = desktop.snapshot();
    assert_eq!(current.revision(), moved);
    assert!(current.ids(A, None, 25)?.is_empty());
    assert_eq!(current.ids(B, None, 25)?, [7, 27]);
    let task = current.get(7)?.unwrap();
    assert_eq!((task.id, task.group, task.version), (7, B, moved));
    assert_eq!(task.body, b"ready");

    // Neither old view was warmed before the move.
    for old in [held, api.snapshot()] {
        assert_eq!(old.revision(), moved - 1);
        assert_eq!(old.ids(A, None, 25)?, [7]);
        assert_eq!(old.ids(B, None, 25)?, [27]);
        let task = old.get(7)?.unwrap();
        assert_eq!((task.group, task.version), (A, original));
        assert_eq!(task.body, b"draft");
    }
    assert_eq!(api.sync()?, moved);
    assert_eq!(api.snapshot().ids(B, None, 25)?, [7, 27]);
    Ok(())
}

#[test]
fn pagination_skips_removed_edges_and_never_fetches_bodies() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    let version = db.insert(7, A, b"task")?;
    for id in (1..=26).rev().filter(|id| *id != 7) {
        db.insert(id, A, b"task")?;
    }
    let peer = db.peer(CACHE)?;
    let before = peer.snapshot();
    assert_eq!(before.ids(A, None, 25)?, (1..=25).collect::<Vec<_>>());
    assert_eq!(before.ids(A, Some(25), 25)?, [26]);
    assert!(before.ids(A, Some(26), 25)?.is_empty());
    assert!(before.ids(A, None, 0)?.is_empty());
    db.update(7, version, B, b"moved")?;
    peer.sync()?;
    let expected: Vec<_> = (1..=26).filter(|id| *id != 7).collect();
    assert_eq!(peer.snapshot().ids(A, None, 25)?, expected);
    assert_eq!(before.ids(A, Some(6), 2)?, [7, 8]);
    assert_eq!(peer.stats().body_reads, 0);
    Ok(())
}

#[test]
fn offline_peer_distinguishes_unavailable_data_from_a_cached_absence() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    db.insert(7, A, b"draft")?;
    db.insert(8, B, b"archive")?;
    let peer = db.peer(CACHE)?;
    let view = peer.snapshot();
    assert_eq!(peer.stats().body_reads, 0);
    assert_eq!(view.ids(A, None, 25)?, [7]);
    assert_eq!(peer.stats().body_reads, 0);
    assert_eq!(view.get(7)?.unwrap().body, b"draft");
    assert!(view.get(99)?.is_none());
    let warm = peer.stats();
    assert!(warm.index_reads > 0);
    assert_eq!(warm.body_reads, 1);
    assert!((1..=CACHE).contains(&warm.used_bytes));

    peer.set_online(false);
    assert_eq!(view.ids(A, None, 25)?, [7]);
    assert_eq!(view.get(7)?.unwrap().body, b"draft");
    assert!(view.get(99)?.is_none());
    assert_eq!(peer.stats().index_reads, warm.index_reads);
    assert_eq!(peer.stats().body_reads, warm.body_reads);
    assert!(view.get(8).is_err());
    assert!(view.ids(B, None, 25).is_err());
    peer.set_online(true);
    assert_eq!(view.get(8)?.unwrap().body, b"archive");
    Ok(())
}

#[test]
fn stale_update_and_duplicate_insert_leave_durable_indexes_unchanged() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("board");
    let committed = {
        let db = Database::open(&path, CACHE)?;
        let initial = db.insert(7, A, b"draft")?;
        let moved = db.update(7, initial, B, b"ready")?;
        assert!(db.update(7, initial, A, b"stale").is_err());
        assert!(db.insert(7, A, b"duplicate").is_err());
        moved
    };
    let reopened = Database::open(&path, CACHE)?;
    let peer = reopened.peer(CACHE)?;
    let view = peer.snapshot();
    assert_eq!(view.revision(), committed);
    assert!(view.ids(A, None, 10)?.is_empty());
    assert_eq!(view.ids(B, None, 10)?, [7]);
    assert_eq!(view.get(7)?.unwrap().body, b"ready");
    Ok(())
}

#[test]
fn moving_back_does_not_duplicate_an_edge_or_overflow_the_cursor() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    let first = db.insert(0, A, b"zero")?;
    db.insert(u64::MAX, A, b"last")?;
    let second = db.update(0, first, B, b"away")?;
    let third = db.update(0, second, A, b"back")?;
    db.update(0, third, A, b"renamed")?;
    let peer = db.peer(CACHE)?;
    let view = peer.snapshot();
    assert_eq!(view.ids(A, None, 5)?, [0, u64::MAX]);
    assert_eq!(view.ids(A, Some(0), 5)?, [u64::MAX]);
    assert!(view.ids(A, Some(u64::MAX), 5)?.is_empty());
    assert!(view.ids(B, None, 5)?.is_empty());
    assert_eq!(view.get(0)?.unwrap().body, b"renamed");
    Ok(())
}

#[test]
fn pages_cross_internal_boundaries_without_overfetching_bodies() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    for id in 0..130 {
        db.insert(id, A, b"task")?;
    }
    let peer = db.peer(CACHE)?;
    let view = peer.snapshot();
    assert_eq!(peer.stats().index_reads, 0);
    assert_eq!(view.ids(A, None, 130)?, (0..130).collect::<Vec<_>>());
    let warm = peer.stats();
    assert_eq!(warm.body_reads, 0);
    peer.set_online(false);
    assert_eq!(view.ids(A, None, 100)?, (0..100).collect::<Vec<_>>());
    assert_eq!(peer.stats(), warm);
    Ok(())
}

#[test]
fn eviction_forces_refetch_at_the_original_revision() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("board"), CACHE)?;
    let first = db.insert(1, A, &[1; 1024])?;
    db.insert(2, A, &[2; 1024])?;
    let peer = db.peer(1536)?;
    let old = peer.snapshot();
    old.get(1)?.unwrap();
    old.get(2)?.unwrap();
    assert!(peer.stats().used_bytes <= 1536);
    peer.set_online(false);
    assert!(old.get(1).is_err());
    assert!(peer.sync().is_err());
    db.update(1, first, B, b"new")?;
    peer.set_online(true);
    peer.sync()?;
    assert_eq!(old.get(1)?.unwrap().body, vec![1; 1024]);
    assert_eq!(peer.stats().body_reads, 3);
    assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"new");
    Ok(())
}
