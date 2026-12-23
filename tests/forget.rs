#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Result};
use serde::{Deserialize, Serialize};

const FORGOTTEN: &str = "revision forgotten";

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "entries")]
struct Entry {
    text: String,
}

fn entry(text: &str) -> Entry {
    Entry { text: text.into() }
}

fn open(files: &Fixture) -> Result<Database> {
    Database::open(files.0.join("db"), 1 << 20)
}

fn error<T>(result: Result<T>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

// TEST_POINT: a reader that was open before the forget must not answer from removed rows.
#[test]
fn snapshot_opened_before_the_forget_fails_with_revision_forgotten() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"old")?;
    let peer = db.peer(1 << 20)?;
    let held = peer.snapshot();
    let head = db.update(1, first, 1, b"new")?;
    db.forget_before(head)?;
    assert_eq!(error(held.get(1)), FORGOTTEN);
    assert_eq!(error(held.ids(1, None, 10)), FORGOTTEN);
    peer.sync()?;
    assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"new");
    Ok(())
}

// TEST_POINT: snapshot_at takes a revision directly and must pass the same floor check.
#[test]
fn snapshot_at_a_revision_below_the_floor_cannot_be_read() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"old")?;
    let head = db.update(1, first, 1, b"new")?;
    db.forget_before(head)?;
    let below = db.peer(0)?.snapshot_at(first)?;
    assert_eq!(error(below.get(1)), FORGOTTEN);
    Ok(())
}

// TEST_POINT: the floor is stored in the file, so it must reach a handle that did not set it.
#[test]
fn forget_by_another_handle_reaches_this_one() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"old")?;
    let held = db.peer(0)?.snapshot();
    let other = open(&files)?;
    let head = other.update(1, first, 1, b"new")?;
    other.forget_before(head)?;
    assert_eq!(db.floor()?, head);
    assert_eq!(error(held.get(1)), FORGOTTEN);
    Ok(())
}

// TEST_POINT: listings that start below the floor must answer with what survived, not fail.
#[test]
fn history_and_changes_below_the_floor_list_what_is_left() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"old")?;
    let second = db.update(1, first, 1, b"new")?;
    let head = db.insert(2, 1, b"other")?;
    let micros = db.commit_micros(second)?;
    db.forget_before(head)?;
    let history = db.raw_history(1, 0, 10)?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].revision, second);
    assert_eq!(history[0].commit_micros, micros);
    let changes = db.changes_since(0, 10)?;
    let revisions: Vec<_> = changes.iter().map(|c| c.revision).collect();
    assert_eq!(revisions, [second, head]);
    assert_eq!(changes[0].commit_micros, micros);
    let listed = db.peer(0)?.snapshot_at(second)?;
    assert_eq!(error(listed.get(1)), FORGOTTEN);
    Ok(())
}

// TEST_POINT: a survivor can be older than the floor and must not be taken for forgotten.
#[test]
fn record_last_written_below_the_floor_stays_readable() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let written = db.insert(1, 1, b"kept")?;
    let floor = db.insert(2, 1, b"later")?;
    db.forget_before(floor)?;
    let head = db.insert(3, 1, b"after")?;
    for revision in [floor, head] {
        let view = db.peer(0)?.snapshot_at(revision)?;
        assert_eq!(view.get(1)?.unwrap().body, b"kept");
    }
    let history = db.raw_history(1, 0, 10)?;
    assert_eq!(history[0].revision, written);
    assert_eq!(history[0].commit_micros, db.commit_micros(written)?);
    Ok(())
}

// TEST_POINT: a peer's cache must not keep a deleted record alive once its history is gone.
#[test]
fn peer_that_read_a_deleted_record_loses_it_after_sync() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let version = db.insert(1, 1, b"doomed")?;
    let peer = db.peer(1 << 20)?;
    assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"doomed");
    assert_eq!(peer.snapshot().ids(1, None, 10)?, [1]);
    let head = db.delete(1, version)?;
    db.forget_before(head)?;
    assert_eq!(peer.sync()?, head);
    assert_eq!(peer.snapshot().get(1)?, None);
    assert!(peer.snapshot().ids(1, None, 10)?.is_empty());
    Ok(())
}

// TEST_POINT: a floor above the head would make the whole database unreadable.
#[test]
fn a_future_revision_cannot_be_forgotten() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let head = db.insert(1, 1, b"a")?;
    assert_eq!(
        error(db.forget_before(head + 1)),
        "revision not yet available"
    );
    assert_eq!(db.floor()?, 0);
    Ok(())
}

// TEST_POINT: repeating a forget is how an interrupted one is finished, so it must be harmless.
#[test]
fn forgetting_the_same_revision_twice_changes_nothing() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"old")?;
    let head = db.update(1, first, 2, b"new")?;
    assert_eq!(db.forget_before(head)?, head);
    let observe = || -> Result<_> {
        let view = db.peer(0)?.snapshot();
        let groups = (view.ids(1, None, 10)?, view.ids(2, None, 10)?);
        Ok((view.get(1)?, groups, db.raw_history(1, 0, 10)?, db.floor()?))
    };
    let before = observe()?;
    assert_eq!(db.forget_before(head)?, head);
    assert_eq!(db.forget_before(first)?, head);
    assert_eq!(observe()?, before);
    Ok(())
}

// TEST_POINT: forgetting removes the rows the next ID was taken from.
#[test]
fn a_forgotten_id_is_not_given_out_again() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Entry>()
        .open(files.0.join("db"))?;
    let entries = db.collection::<Entry>()?;
    entries.create(0, &entry("kept"))?;
    let newest = entries.create(0, &entry("doomed"))?;
    let head = entries.delete(newest, 2)?;
    db.forget_before(head)?;
    let next = entries.create(0, &entry("next"))?;
    assert_eq!(next, Id::new(newest.raw() + 1));
    Ok(())
}
