#[allow(dead_code)]
mod common;

use common::Fixture;
use rust_database::{
    Database, Entity, Id, Result,
    discussion::{Author, AuthorKind},
};

fn person() -> Author {
    Author {
        name: "Alex".into(),
        kind: AuthorKind::Human,
    }
}

#[test]
fn retry_after_restart_returns_original_result_without_rebuilding() -> Result<()> {
    let dir = Fixture::new()?;
    let open = || {
        Database::builder()
            .collection::<Author>()
            .open(dir.0.join("db"))
    };
    let db = open()?;
    let first = db.transaction_once(7, b"create Alex", |tx| {
        tx.collection::<Author>()?.create(0, &person())
    })?;
    assert_eq!(
        (first.revision, first.value.raw(), first.replayed),
        (1, 1, false)
    );
    drop(db);
    let db = open()?;
    db.collection::<Author>()?.delete(Id::new(1), 1)?;
    let retry =
        db.transaction_once::<Id<Author>>(7, b"create Alex", |_| panic!("unexpected retry"))?;
    assert_eq!(
        (retry.revision, retry.value.raw(), retry.replayed),
        (1, 1, true)
    );
    assert!(
        db.transaction_once::<u64>(7, b"changed", |_| panic!())
            .is_err()
    );
    assert_eq!(db.peer(0)?.snapshot().revision(), 2);
    Ok(())
}

#[test]
fn failed_request_leaves_no_receipt_and_racing_retries_commit_once() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .open(dir.0.join("db"))?;
    assert!(
        db.transaction_once(12, b"create", |tx| {
            tx.collection::<Author>()?.delete(Id::new(1), 1)
        })
        .is_err()
    );
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let run = || {
        db.transaction_once(12, b"create", |tx| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(tx.collection::<Author>()?.create(0, &person())?.raw())
        })
    };
    let receipts = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8).map(|_| s.spawn(run)).collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    assert_eq!(calls.into_inner(), 1);
    assert_eq!(receipts.iter().filter(|r| !r.replayed).count(), 1);
    assert!(receipts.iter().all(|r| (r.revision, r.value) == (1, 1)));
    Ok(())
}

#[test]
fn changes_page_whole_commits_and_history_preserves_deletion() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::builder()
        .collection::<Author>()
        .open(dir.0.join("db"))?;
    db.transaction(|tx| {
        let mut a = tx.collection::<Author>()?;
        a.create(0, &person())?;
        a.create(1, &person())?;
        Ok(())
    })?;
    db.insert(1, 0, b"other")?;
    let authors = db.collection::<Author>()?;
    authors.update(1, 1, 1, &person())?;
    authors.delete(Id::new(1), 3)?;
    let initial = db.changes_since(0, 1)?;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].records.len(), 2);
    assert_eq!(initial[0].records[0].collection, Author::NAME);
    assert_eq!(initial[0].commit_micros, db.commit_micros(1)?);
    let rest = db.changes_since(initial[0].revision, 3)?;
    assert_eq!(rest[0].records[0].collection, "");
    assert_eq!(db.raw_history(1, 0, 10)?[0].revision, 2);
    assert!(rest[2].records[0].deleted);
    assert!(db.changes_since(5, 1).is_err());
    assert!(db.changes_since(4, 1)?.is_empty());
    let history = db.history(Id::<Author>::new(1), 0, 2)?;
    assert_eq!(
        history.iter().map(|v| v.revision).collect::<Vec<_>>(),
        [1, 3]
    );
    let deletion = db.history(Id::<Author>::new(1), 3, 2)?;
    assert_eq!(deletion.len(), 1);
    assert!(deletion[0].deleted);
    assert!(db.history(Id::<Author>::new(1), 4, 2)?.is_empty());
    Ok(())
}
