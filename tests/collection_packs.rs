#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, PublishedSnapshot, Result};
use std::fs;

#[test]
fn sweep_retains_history_and_removes_only_unreachable_whole_packs() -> Result<()> {
    let f = Fixture::new()?;
    let db = Database::open(f.0.join("db"), 1 << 20)?;
    let dir = f.0.join("published");
    db.insert(1, 1, b"first")?;
    db.checkpoint(&dir)?;
    db.update(1, 1, 2, b"second")?;
    db.checkpoint(&dir)?;
    // Simulate interruption between final pack sync and HEAD replacement.
    let head = fs::read(dir.join("HEAD"))?;
    db.insert(2, 2, b"unpublished")?;
    db.publish(&dir)?;
    fs::write(dir.join("HEAD"), head)?;
    let unrelated = dir.join("blocks").join("unknown.pack");
    fs::write(&unrelated, b"unrelated file")?;
    let foreign = Database::open(f.0.join("foreign"), 1 << 20)?;
    assert!(foreign.collect_unreachable_packs(&dir).is_err());
    assert_eq!(db.collect_unreachable_packs(&dir)?, 1);
    assert_eq!(db.collect_unreachable_packs(&dir)?, 0);
    assert_eq!(fs::read(&unrelated)?, b"unrelated file");
    let view = PublishedSnapshot::open_local(&dir, 0)?;
    assert_eq!(view.revision(), 2);
    assert_eq!(view.get(1)?.unwrap().body, b"second");
    assert_eq!(view.snapshot_at(1)?.get(1)?.unwrap().body, b"first");
    db.publish(&dir)?;
    assert_eq!(
        PublishedSnapshot::open_local(&dir, 0)?
            .get(2)?
            .unwrap()
            .body,
        b"unpublished"
    );
    Ok(())
}

#[test]
fn missing_history_aborts_before_sweep() -> Result<()> {
    let f = Fixture::new()?;
    let db = Database::open(f.0.join("db"), 1 << 20)?;
    let dir = f.0.join("published");
    db.insert(1, 1, b"first")?;
    db.checkpoint(&dir)?;
    let base = fs::read_dir(dir.join("blocks"))?.next().unwrap()?.path();
    db.update(1, 1, 2, b"second")?;
    db.checkpoint(&dir)?;
    let head = fs::read(dir.join("HEAD"))?;
    db.insert(2, 2, b"unpublished")?;
    db.publish(&dir)?;
    fs::write(dir.join("HEAD"), head)?;
    fs::rename(base, f.0.join("missing"))?;
    assert!(db.collect_unreachable_packs(&dir).is_err());
    assert_eq!(fs::read_dir(dir.join("blocks"))?.count(), 2);
    Ok(())
}
