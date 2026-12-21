use super::{
    NAMES, NODE, RAW, Scratch, Storage,
    disk::SimulatedDisk,
    model::{self, State, View, Write},
    open, published,
};
use crate::{Database, MAX_RECORD, RemotePeer, Result, SegmentServer};

fn both(db: &Database, files: &Scratch, check: impl Fn(&dyn View) -> Result<()>) -> Result<()> {
    let _disk = SimulatedDisk::install();
    let path = files.0.join("segments");
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let remote = RemotePeer::connect(server.addr(), &files.0.join("peer"), 1 << 20)?;
    check(&db.peer(1 << 20)?.snapshot())?;
    check(&remote.snapshot())?;
    db.0.verify(&NAMES)?;
    published::verify(db, &path)?;
    Ok(())
}

#[test]
fn extreme_ids_and_groups_are_ordinary_values() -> Result<()> {
    let files = Scratch::new()?;
    let db = open(&Storage::default())?;
    let ids = [0, 1, u64::MAX - 1, u64::MAX];
    for group in [0, u64::MAX] {
        for id in ids {
            let id = if group == 0 { id } else { id ^ (1 << 40) };
            db.insert(id, group, &id.to_be_bytes())?;
        }
    }
    both(&db, &files, |view| {
        assert_eq!(view.group(RAW, 0, None, 10)?, ids);
        assert_eq!(view.group(RAW, 0, Some(0), 10)?, ids[1..]);
        assert_eq!(view.group(RAW, 0, Some(u64::MAX - 1), 10)?, [u64::MAX]);
        assert!(view.group(RAW, 0, Some(u64::MAX), 10)?.is_empty());
        assert!(view.group(RAW, 0, None, 0)?.is_empty());
        assert!(view.group(RAW, 1, None, 10)?.is_empty());
        assert_eq!(view.group(RAW, u64::MAX, None, 10)?.len(), 4);
        for id in ids {
            assert_eq!(view.record(RAW, id)?.unwrap().body, id.to_be_bytes());
        }
        Ok(())
    })
}

#[test]
fn record_size_limit_is_exact_and_readable_everywhere() -> Result<()> {
    let files = Scratch::new()?;
    let db = open(&Storage::default())?;
    let sizes = [0, 1, MAX_RECORD - 1, MAX_RECORD];
    for (id, size) in sizes.into_iter().enumerate() {
        db.insert(id as u64, 0, &vec![id as u8; size])?;
    }
    let before = db.0.revision()?;
    assert!(db.insert(9, 0, &vec![0; MAX_RECORD + 1]).is_err());
    assert!(db.update(1, 2, 0, &vec![0; MAX_RECORD + 1]).is_err());
    assert_eq!(db.0.revision()?, before);
    both(&db, &files, |view| {
        for (id, size) in sizes.into_iter().enumerate() {
            let body = view.record(RAW, id as u64)?.unwrap().body;
            assert_eq!(body, vec![id as u8; size]);
        }
        assert!(view.record(RAW, 9)?.is_none());
        Ok(())
    })
}

#[test]
fn page_boundaries_lose_and_repeat_nothing() -> Result<()> {
    for count in [31_u64, 32, 33, 63, 64, 65, 127, 128, 129] {
        let files = Scratch::new()?;
        let db = open(&Storage::default())?;
        let batch: Vec<_> = (0..count)
            .map(|id| Write {
                collection: NODE,
                id,
                parent: Some(0),
                ..Write::default()
            })
            .collect();
        model::commit(&db, &batch)?;
        let expected: Vec<_> = (0..count).collect();
        both(&db, &files, |view| {
            for size in [1, 31, 32, 63, 64, 65, 128, 129, 500] {
                let mut groups = Vec::new();
                let mut links = Vec::new();
                for _ in 0..=count as usize / size {
                    groups.extend(view.group(NODE, 0, groups.last().copied(), size)?);
                    links.extend(view.children(NODE, 0, links.last().copied(), size)?);
                }
                assert_eq!(groups, expected, "{count} records by {size}");
                assert_eq!(links, expected, "{count} links by {size}");
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn recent_index_folds_at_exactly_128_revisions() -> Result<()> {
    for pending in [127_u64, 128, 129, 257] {
        let _disk = SimulatedDisk::install();
        let files = Scratch::new()?;
        let path = files.0.join("segments");
        let db = open(&Storage::default())?;
        let mut state = State::new();
        let mut commit = |write: Write| -> Result<()> {
            model::commit(&db, std::slice::from_ref(&write))?;
            state = model::apply(&state, &[write])?.unwrap();
            Ok(())
        };
        commit(Write::default())?;
        db.checkpoint(&path)?;
        for n in 1..=pending {
            commit(Write {
                expected: Some(n),
                group: n % 3,
                text: n.to_be_bytes().to_vec(),
                ..Write::default()
            })?;
        }
        db.publish(&path)?;
        let server = SegmentServer::start(&path)?;
        let peer = RemotePeer::connect(server.addr(), &files.0.join("peer"), 1 << 20)?;
        let folded = if pending < 128 {
            1
        } else {
            1 + pending / 128 * 128
        };
        assert_eq!(peer.snapshot().indexed_revision(), folded, "{pending}");
        model::check(&peer.snapshot(), &state, &[0], 3)?;
        published::verify(&db, &path)?;
    }
    Ok(())
}
