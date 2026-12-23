#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const PATH: &str = "RUST_DB_FORGET_PATH";
const RECORDS: u64 = 10_000;
const DEADLINE: Duration = Duration::from_secs(30);

#[derive(Entity, Serialize, Deserialize)]
#[entity(name = "rows")]
struct Row {
    text: String,
}

fn row(text: &str) -> Row {
    Row { text: text.into() }
}

fn open(path: &Path) -> Result<Database> {
    Database::builder().collection::<Row>().open(path)
}

fn child(test: &str, path: &Path) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", test])
        .env(PATH, path)
        .stdout(Stdio::null());
    Ok(command)
}

fn forget_all(path: PathBuf) -> Result<()> {
    let db = open(&path)?;
    db.forget_before(db.peer(0)?.snapshot().revision())?;
    Ok(())
}

// TEST_POINT: another process changes the floor under readers that are already open.
#[test]
fn forget_by_another_process_is_seen_by_open_readers() -> Result<()> {
    if let Some(path) = std::env::var_os(PATH) {
        return forget_all(path.into());
    }
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let rows = db.collection::<Row>()?;
    let id = rows.create(0, &row("old"))?;
    let peer = db.peer(0)?;
    let held = peer.snapshot();
    let head = rows.update(id.raw(), 1, 0, &row("new"))?;
    let name = "forget_by_another_process_is_seen_by_open_readers";
    assert!(child(name, &path)?.status()?.success());
    let error = held.resolve(id).err().ok_or("read a forgotten revision")?;
    assert_eq!(error.to_string(), "revision forgotten");
    assert!(peer.snapshot_at(0)?.resolve(id).is_err());
    assert_eq!(db.history(id, 0, 10)?.len(), 1);
    assert_eq!(peer.sync()?, head);
    assert_eq!(peer.snapshot().resolve(id)?.unwrap().text, "new");
    Ok(())
}

fn fill(db: &Database) -> Result<u64> {
    let (created, ids) = db.transaction_with(|tx| {
        let mut rows = tx.collection::<Row>()?;
        (0..RECORDS)
            .map(|_| rows.create(1, &row("old")))
            .collect::<Result<Vec<_>>>()
    })?;
    db.transaction(|tx| {
        let mut rows = tx.collection::<Row>()?;
        ids.iter()
            .try_for_each(|id| rows.update(id.raw(), created, 1, &row("new")))
    })
}

// TEST_POINT: the floor is raised first, so a process can die with most versions still stored.
#[test]
fn forget_killed_midway_is_finished_by_the_next_call() -> Result<()> {
    if let Some(path) = std::env::var_os(PATH) {
        return forget_all(path.into());
    }
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let head = fill(&db)?;
    let name = "forget_killed_midway_is_finished_by_the_next_call";
    let mut running = child(name, &path)?.spawn()?;
    let deadline = Instant::now() + DEADLINE;
    while db.floor()? != head {
        if Instant::now() > deadline {
            running.kill()?;
            return Err("the child never raised the floor".into());
        }
    }
    let held = db.transaction(|_| {
        running.kill()?;
        running.wait()?;
        Err("nothing to commit".into())
    });
    assert!(held.is_err());
    let last = Id::<Row>::new(RECORDS);
    assert_eq!(db.history(last, 0, 10)?.len(), 2, "the forget had finished");

    assert_eq!(db.forget_before(head)?, head);
    assert_eq!(db.history(last, 0, 10)?.len(), 1);
    let view = db.peer(0)?.snapshot();
    for id in (1..=RECORDS).map(Id::<Row>::new) {
        assert_eq!(view.resolve(id)?.ok_or("missing row")?.text, "new");
    }
    assert!(db.peer(0)?.snapshot_at(1)?.resolve(last).is_err());
    Ok(())
}
