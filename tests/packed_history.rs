#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, MAX_RECORD, PublishedSnapshot, Result};

#[test]
fn history_survives_pack_boundaries_and_checkpoint() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("db"), 2 << 20)?;
    let path = files.0.join("published");
    let mut data = vec![0; MAX_RECORD];
    for id in 1..=9 {
        data[0] = id as u8;
        db.insert(id, 0, &data)?;
    }
    db.checkpoint(&path)?;
    let first = PublishedSnapshot::open_local(&path, 0)?;
    for id in 1..=9 {
        data[0] = id as u8 + 10;
        db.update(id, id, 1, &data)?;
    }
    db.delete(1, 10)?;
    db.checkpoint(&path)?;
    let last = PublishedSnapshot::open_local(&path, 0)?;
    assert_eq!(last.get(1)?, None);
    assert_eq!(last.ids(1, None, 10)?, (2..=9).collect::<Vec<_>>());
    for id in 1..=9 {
        assert_eq!(first.get(id)?.unwrap().body[0], id as u8);
        let at = last.snapshot_at(9 + id)?;
        assert_eq!(at.get(id)?.unwrap().body[0], id as u8 + 10);
        assert_eq!(at.ids(1, None, 10)?, (1..=id).collect::<Vec<_>>());
    }
    Ok(())
}
