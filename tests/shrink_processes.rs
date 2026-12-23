#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Result};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
};

const PATH: &str = "RUST_DB_SHRINK_PATH";
const COPYING: &str = "@copying";

fn open(path: &Path) -> Result<Database> {
    Database::open(path, 1 << 20)
}

fn child(test: &str, path: &Path) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", test, "--nocapture"])
        .env(PATH, path)
        .stdout(Stdio::piped());
    Ok(command)
}

fn fill(db: &Database) -> Result<u64> {
    let mut head = 0;
    for id in 1..=20 {
        head = db.insert(id, 1, &vec![id as u8; 1_000_000])?;
    }
    Ok(head)
}

fn intact(db: &Database) -> Result<()> {
    let view = db.peer(0)?.snapshot();
    for id in 1..=20 {
        let found = view.get(id)?.ok_or("missing record")?;
        assert!(found.body == vec![id as u8; 1_000_000], "record {id}");
    }
    Ok(())
}

// TEST_POINT: a process that has the file open must move to the copy another process made.
#[test]
fn a_handle_reads_after_another_process_shrinks() -> Result<()> {
    if let Some(path) = std::env::var_os(PATH) {
        open(Path::new(&path))?.shrink()?;
        return Ok(());
    }
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = open(&path)?;
    let head = fill(&db)?;
    let held = db.peer(0)?.snapshot();
    let name = "a_handle_reads_after_another_process_shrinks";
    let output = child(name, &path)?.output()?;
    assert!(output.status.success());
    assert_eq!(held.get(20)?.unwrap().body, vec![20; 1_000_000]);
    intact(&db)?;
    assert_eq!(db.insert(21, 1, b"after")?, head + 1);
    Ok(())
}

fn shrink_until_killed(path: &Path) -> Result<()> {
    open(path)?.shrink_while(|| {
        println!("{COPYING}");
        loop {
            std::thread::park();
        }
    })?;
    Ok(())
}

// TEST_POINT: the copy is half written when the process dies, so the original is all there is.
#[test]
fn a_shrink_killed_midway_loses_nothing() -> Result<()> {
    if let Some(path) = std::env::var_os(PATH) {
        return shrink_until_killed(Path::new(&path));
    }
    let files = Fixture::new()?;
    let path = files.0.join("db");
    fill(&open(&path)?)?;
    let name = "a_shrink_killed_midway_loses_nothing";
    let mut running = child(name, &path)?.spawn()?;
    let output = BufReader::new(running.stdout.take().ok_or("no output")?);
    let mut copying = false;
    for line in output.lines() {
        if line?.contains(COPYING) {
            copying = true;
            break;
        }
    }
    running.kill()?;
    running.wait()?;
    assert!(copying, "the child never started copying");
    let partial = files.0.join("db.shrinking");
    assert!(partial.exists());
    let db = open(&path)?;
    intact(&db)?;
    assert!(!partial.exists());
    Ok(())
}
