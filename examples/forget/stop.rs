use rust_database::{Database, Result};
use std::{cell::Cell, fs, path::Path};

const GROUP: u64 = 1;
const RECORDS: u64 = 80;
const DELETED: u64 = 40;
const RECORD_BYTES: usize = 1_000_000;
const STOP_AT: u32 = 3;

fn read_all(db: &Database) -> Result<usize> {
    let view = db.peer(0)?.snapshot();
    let mut kept = 0;
    for id in 1..=RECORDS {
        if let Some(record) = view.get(id)? {
            if record.body != vec![id as u8; RECORD_BYTES] {
                return Err("wrong record".into());
            }
            kept += 1;
        }
    }
    Ok(kept)
}

pub fn run(path: &Path) -> Result<()> {
    let db = Database::open(path, 32 << 20)?;
    let mut revision = 0;
    for id in 1..=RECORDS {
        revision = db.insert(id, GROUP, &vec![id as u8; RECORD_BYTES])?;
        if id <= DELETED {
            revision = db.delete(id, revision)?;
        }
    }
    db.forget_before(revision)?;
    let length = fs::metadata(path)?.len();
    println!("before: {length} bytes, free_bytes {}", db.free_bytes()?);
    println!("reads:  {} records", read_all(&db)?);

    let asked = Cell::new(0);
    let stopped = db.shrink_while(|| {
        asked.set(asked.get() + 1);
        asked.get() < STOP_AT
    })?;
    let mut partial = path.as_os_str().to_owned();
    partial.push(".shrinking");
    println!("stopped at question {}: {stopped:?}", asked.get());
    println!(
        "after:  {} bytes, .shrinking left: {}",
        fs::metadata(path)?.len(),
        Path::new(&partial).exists()
    );
    println!("reads:  {} records", read_all(&db)?);
    let written = db.insert(RECORDS + 1, GROUP, b"written after the stop")?;
    println!("write after the stop: revision {written}");

    asked.set(0);
    let returned = db.shrink_while(|| {
        asked.set(asked.get() + 1);
        true
    })?;
    println!("went through after {} questions: {returned:?}", asked.get());
    println!(
        "after:  {} bytes, free_bytes {}",
        fs::metadata(path)?.len(),
        db.free_bytes()?
    );
    println!("reads:  {} records", read_all(&db)?);
    Ok(())
}
