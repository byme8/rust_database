#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Result};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, fs, path::Path};

const MARKER: &str = "private-marker-text";

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "papers")]
struct Paper {
    #[index]
    title: String,
    text: String,
}

fn paper(title: &str, text: &str) -> Paper {
    Paper {
        title: title.into(),
        text: text.into(),
    }
}

fn open(path: &Path) -> Result<Database> {
    Database::builder().collection::<Paper>().open(path)
}

fn occurrences(path: &Path) -> Result<usize> {
    let bytes = fs::read(path)?;
    let marker = MARKER.as_bytes();
    let found = bytes.windows(marker.len()).filter(|w| *w == marker);
    Ok(found.count())
}

fn forgotten_bytes_are_gone(write: impl FnOnce(&Database) -> Result<u64>) -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let head = write(&db)?;
    assert!(occurrences(&path)? > 0);
    db.forget_before(head)?;
    db.shrink()?;
    assert_eq!(occurrences(&path)?, 0);
    Ok(())
}

fn rewritten(db: &Database, title: &str, text: &str) -> Result<u64> {
    let papers = db.collection::<Paper>()?;
    let id = papers.create(0, &paper(title, text))?;
    papers.update(id.raw(), 1, 0, &paper("public", "public"))
}

// TEST_POINT: a small value shares its page with others that stay.
#[test]
fn shrink_removes_a_small_forgotten_body() -> Result<()> {
    forgotten_bytes_are_gone(|db| rewritten(db, "title", MARKER))
}

// TEST_POINT: a large value takes pages of its own, which stay in the file until it is copied.
#[test]
fn shrink_removes_a_forgotten_body_of_one_megabyte() -> Result<()> {
    let long = MARKER.repeat(1_040_000 / MARKER.len());
    forgotten_bytes_are_gone(|db| rewritten(db, "title", &long))
}

// TEST_POINT: an indexed text is stored in the index keys as well as in the body.
#[test]
fn shrink_removes_a_forgotten_indexed_text() -> Result<()> {
    forgotten_bytes_are_gone(|db| rewritten(db, MARKER, "text"))
}

// TEST_POINT: a thousand deletions empty whole pages, which keep their old content.
#[test]
fn shrink_removes_a_group_of_a_thousand_deleted_records() -> Result<()> {
    forgotten_bytes_are_gone(|db| {
        let (created, ids) = db.transaction_with(|tx| {
            let mut papers = tx.collection::<Paper>()?;
            (0..1000)
                .map(|_| papers.create(7, &paper("crowd", MARKER)))
                .collect::<Result<Vec<_>>>()
        })?;
        db.transaction(|tx| {
            let mut papers = tx.collection::<Paper>()?;
            ids.iter().try_for_each(|id| papers.delete(*id, created))
        })
    })
}

fn deleted_megabytes(db: &Database, count: u64) -> Result<u64> {
    let text = "x".repeat(1_000_000);
    let (created, ids) = db.transaction_with(|tx| {
        let mut papers = tx.collection::<Paper>()?;
        (0..count)
            .map(|_| papers.create(0, &paper("bulk", &text)))
            .collect::<Result<Vec<_>>>()
    })?;
    db.transaction(|tx| {
        let mut papers = tx.collection::<Paper>()?;
        ids.iter().try_for_each(|id| papers.delete(*id, created))
    })
}

// TEST_POINT: shrinking exists to give the space back to the disk.
#[test]
fn a_hundred_deleted_megabytes_leave_a_file_under_five() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let head = deleted_megabytes(&db, 100)?;
    let written = fs::metadata(&path)?.len();
    assert!(written > 100_000_000);
    db.forget_before(head)?;
    let returned = db.shrink()?;
    let length = fs::metadata(&path)?.len();
    assert!(length < 5_000_000, "{length} bytes");
    assert_eq!(returned, written - length);
    Ok(())
}

// TEST_POINT: an application decides from free_bytes whether a shrink is worth running.
#[test]
fn free_bytes_fall_after_a_shrink() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files.0.join("db"))?;
    let head = deleted_megabytes(&db, 10)?;
    db.forget_before(head)?;
    let free = db.free_bytes()?;
    assert!(free > 0);
    db.shrink()?;
    assert!(db.free_bytes()? < free);
    Ok(())
}

// TEST_POINT: a stopped shrink must neither replace the file nor leave the copy behind.
#[test]
fn a_stopped_shrink_leaves_the_file_as_it_was() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let head = deleted_megabytes(&db, 20)?;
    let kept = db
        .collection::<Paper>()?
        .create(0, &paper("kept", "kept"))?;
    db.forget_before(head)?;
    let before = fs::read(&path)?;
    let asked = Cell::new(0);
    let stopped = db.shrink_while(|| {
        asked.set(asked.get() + 1);
        asked.get() < 3
    })?;
    assert_eq!(stopped, None);
    assert!(fs::read(&path)? == before, "the file changed");
    assert!(!files.0.join("db.shrinking").exists());
    let view = db.peer(0)?.snapshot();
    assert_eq!(view.resolve(kept)?.unwrap().text, "kept");
    Ok(())
}

// TEST_POINT: the file is replaced under a second handle of the same process.
#[test]
fn another_handle_reads_and_writes_after_a_shrink() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let other = open(&path)?;
    let head = rewritten(&db, "title", "old")?;
    let held = other.peer(0)?.snapshot();
    db.forget_before(head)?;
    db.shrink()?;
    let id = Id::<Paper>::new(1);
    assert_eq!(held.resolve(id)?.unwrap().text, "public");
    let next = other
        .collection::<Paper>()?
        .create(0, &paper("next", "n"))?;
    assert_eq!(db.peer(0)?.snapshot().resolve(next)?.unwrap().text, "n");
    Ok(())
}

// TEST_POINT: without the check the shrink would wait for its own transaction forever.
#[test]
fn shrink_inside_a_transaction_fails() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files.0.join("db"))?;
    let result = db.transaction(|tx| {
        tx.collection::<Paper>()?.create(0, &paper("a", "a"))?;
        db.shrink().map(drop)
    });
    let error = result.err().ok_or("shrank inside a transaction")?;
    assert_eq!(error.to_string(), "shrink inside a transaction");
    Ok(())
}
