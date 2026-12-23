use rust_database::{Database, Result};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};

const GROUP: u64 = 1;
const RECORDS: u64 = 100;
const RECORD_BYTES: usize = 1_000_000;
const KEPT: u64 = RECORDS + 1;

fn read_until(db: &Database, done: &AtomicBool) -> Result<usize> {
    let mut reads = 0;
    while !done.load(Ordering::Acquire) {
        let kept = db.peer(0)?.snapshot().get(KEPT)?.ok_or("missing record")?;
        if kept.body != b"kept" {
            return Err("wrong record".into());
        }
        reads += 1;
    }
    Ok(reads)
}

pub fn run(path: &Path) -> Result<()> {
    let db = Database::open(path, 32 << 20)?;
    for id in 1..=RECORDS {
        let version = db.insert(id, GROUP, &vec![b'x'; RECORD_BYTES])?;
        db.delete(id, version)?;
    }
    let revision = db.insert(KEPT, GROUP, b"kept")?;
    println!("written and deleted: {} bytes", fs::metadata(path)?.len());
    db.forget_before(revision)?;
    println!("after forget_before: {} bytes", fs::metadata(path)?.len());

    let done = AtomicBool::new(false);
    let started = Instant::now();
    let (returned, reads) = thread::scope(|scope| {
        let reader = scope.spawn(|| read_until(&db, &done));
        let returned = db.shrink();
        let took = started.elapsed();
        done.store(true, Ordering::Release);
        println!("shrink took {took:?} beside a reading thread");
        (returned, reader.join())
    });
    println!("after shrink:        {} bytes", fs::metadata(path)?.len());
    println!("shrink returned {} bytes", returned?);
    let reads = reads.map_err(|_| "the reading thread panicked")??;
    println!("reads of the other thread, all correct: {reads}");
    Ok(())
}
