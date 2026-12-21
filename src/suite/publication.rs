use super::{
    NODE, Scratch, Storage, TAG,
    disk::SimulatedDisk,
    model::{self, State, Write},
    open, published,
};
use crate::{Database, RemotePeer, Result, SegmentServer};
use std::path::Path;

fn writes(from: u64, count: u64) -> impl Iterator<Item = Write> {
    (from..from + count).map(|id| Write {
        collection: if id == 0 { TAG } else { NODE },
        id,
        group: id % 2,
        tag: (id > 0).then_some(0),
        text: vec![id as u8; 20],
        ..Write::default()
    })
}

fn fill(db: &Database, state: &mut State, from: u64, count: u64) -> Result<()> {
    for write in writes(from, count) {
        *state = model::apply(state, std::slice::from_ref(&write))?.unwrap();
        model::commit(db, &[write])?;
    }
    Ok(())
}

type Publish = fn(&Database, &Path) -> Result<u64>;
const MODES: [(&str, Publish); 2] = [
    ("publish", |db, path| db.publish(path)),
    ("checkpoint", |db, path| db.checkpoint(path)),
];

fn valid_or_absent(db: &Database, path: &Path, before: u64, after: u64) -> Result<()> {
    if before == 0 && !path.join("HEAD").exists() {
        return Ok(());
    }
    let revision = published::verify(db, path)?.revision;
    assert!([before, after].contains(&revision), "revision {revision}");
    Ok(())
}

fn interrupted(first: bool, power_loss: bool, sticky: bool) -> Result<()> {
    let disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let db = open(&Storage::default())?;
    let mut state = State::new();
    fill(&db, &mut state, 0, 2)?;
    if first {
        std::fs::create_dir_all(files.0.join("template/blocks"))?;
    } else {
        db.checkpoint(files.0.join("template"))?;
        fill(&db, &mut state, 2, 3)?;
    }
    let (before, after) = if first { (0, 2) } else { (2, 5) };
    for (name, publish) in MODES {
        for n in 1.. {
            let path = files.copy("template", &format!("{name}-{n}"))?;
            disk.fail(n, sticky);
            let result = publish(&db, &path);
            let hit = disk.heal();
            assert!(hit || result.is_ok());
            if power_loss {
                disk.power_loss()?;
            }
            valid_or_absent(&db, &path, before, after)?;
            assert_eq!(publish(&db, &path)?, after, "{name} retry after fault {n}");
            assert_eq!(published::verify(&db, &path)?.revision, after);
            if !hit {
                assert!(n > 5);
                break;
            }
        }
    }
    Ok(())
}

#[test]
fn failed_first_publication_can_be_retried() -> Result<()> {
    interrupted(true, false, false)?;
    interrupted(true, true, true)
}

#[test]
fn failed_later_publication_keeps_a_valid_head() -> Result<()> {
    interrupted(false, false, false)?;
    interrupted(false, true, true)
}

// TEST_POINT: Disk::put skips a block whose directory entry was never synced.
#[test]
#[ignore = "BROKEN: a retry can publish a HEAD whose last block is not durable"]
fn publication_retried_after_a_failed_sync_survives_power_loss() -> Result<()> {
    let disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let db = open(&Storage::default())?;
    let mut state = State::new();
    fill(&db, &mut state, 0, 2)?;
    db.checkpoint(files.0.join("template"))?;
    fill(&db, &mut state, 2, 1)?;
    let mut broken = Vec::new();
    for n in 1.. {
        let path = files.copy("template", &format!("run-{n}"))?;
        disk.fail(n, false);
        let _ = db.publish(&path);
        let hit = disk.heal();
        db.publish(&path)?;
        disk.power_loss()?;
        if let Err(error) = published::verify(&db, &path) {
            broken.push(format!("operation {n}: {error}"));
        }
        if !hit {
            break;
        }
    }
    assert!(broken.is_empty(), "published data lost: {broken:#?}");
    Ok(())
}

#[test]
fn interrupted_peer_cache_never_serves_wrong_data() -> Result<()> {
    let disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let db = open(&Storage::default())?;
    let mut state = State::new();
    fill(&db, &mut state, 0, 4)?;
    let path = files.0.join("segments");
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let ids = [0, 1, 2, 3];
    let read = |peer: &RemotePeer| model::check(&peer.snapshot(), &state, &ids, 2);
    for n in 1.. {
        let cache = files.0.join(format!("peer-{n}"));
        disk.fail(n, true);
        let result = RemotePeer::connect(server.addr(), &cache, 0).and_then(|p| read(&p));
        let hit = disk.heal();
        assert!(hit || result.is_ok());
        disk.power_loss()?;
        if let Ok(offline) = RemotePeer::offline(&cache, 0) {
            let _ = read(&offline);
        }
        read(&RemotePeer::connect(server.addr(), &cache, 0)?)?;
        read(&RemotePeer::offline(&cache, 0)?)?;
        if !hit {
            break;
        }
    }
    Ok(())
}

#[test]
#[ignore = "BROKEN: the first fold keeps removed index entries in the base"]
fn first_checkpoint_after_an_empty_one_drops_removed_entries() -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let path = files.0.join("segments");
    let db = open(&Storage::default())?;
    db.checkpoint(&path)?;
    let version = db.insert(1, 0, b"")?;
    db.update(1, version, 1, b"")?;
    db.checkpoint(&path)?;
    assert_eq!(published::verify(&db, &path)?.base_tombstones, 0);
    Ok(())
}

#[test]
#[ignore = "BROKEN: the first publication leaves most stored blocks unreachable"]
fn first_publication_stores_only_reachable_blocks() -> Result<()> {
    let _disk = SimulatedDisk::install();
    let files = Scratch::new()?;
    let path = files.0.join("segments");
    let db = open(&Storage::default())?;
    fill(&db, &mut State::new(), 0, 100)?;
    db.checkpoint(&path)?;
    let report = published::verify(&db, &path)?;
    assert!(
        report.stored <= report.reachable * 2,
        "{} blocks stored, {} reachable",
        report.stored,
        report.reachable
    );
    Ok(())
}
