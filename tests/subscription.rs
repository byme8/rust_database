#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Event, RemotePeer, Result, RowChange, SegmentServer, Snapshot};

fn page(view: &Snapshot) -> Result<Vec<(u64, Vec<u8>)>> {
    view.ids(1, None, 2)?
        .into_iter()
        .map(|id| Ok((id, view.get(id)?.unwrap().body)))
        .collect()
}

#[test]
fn initial_registration_and_page_replacement_are_atomic() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::open(dir.0.join("db"), 1 << 20)?;
    db.insert(1, 1, b"a")?;
    db.insert(2, 1, b"b")?;
    db.insert(3, 1, b"c")?;
    let mut feed = db.subscribe(8, page)?;
    db.update(1, 1, 2, b"moved")?;
    db.update(2, 2, 1, b"edited")?;
    assert!(db.update(2, 2, 1, b"conflict").is_err());
    assert_eq!(
        feed.try_next()?,
        Some(Event::Initial {
            revision: 3,
            rows: vec![(1, b"a".to_vec()), (2, b"b".to_vec())]
        })
    );
    assert_eq!(
        feed.try_next()?,
        Some(Event::Delta {
            revision: 4,
            changes: vec![
                RowChange::Removed {
                    position: 0,
                    key: 1
                },
                RowChange::Added {
                    position: 1,
                    key: 3,
                    value: b"c".to_vec()
                },
            ]
        })
    );
    assert_eq!(
        feed.try_next()?,
        Some(Event::Delta {
            revision: 5,
            changes: vec![RowChange::Changed {
                position: 0,
                key: 2,
                value: b"edited".to_vec()
            },]
        })
    );
    assert_eq!(feed.try_next()?, None);
    db.insert(4, 2, b"other")?;
    assert_eq!(feed.try_next()?, None);
    assert_eq!(feed.revision(), 6);
    Ok(())
}

#[test]
fn local_peer_observes_sync_and_resync_discards_the_backlog() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::open(dir.0.join("db"), 1 << 20)?;
    let peer = db.peer(1 << 20)?;
    assert!(peer.subscribe(0, page).is_err());
    assert!(peer.subscribe(1, |_| Ok(vec![(1, 0), (1, 1)])).is_err());
    let mut feed = peer.subscribe(1, page)?;
    assert_eq!(
        feed.try_next()?,
        Some(Event::Initial {
            revision: 0,
            rows: vec![]
        })
    );
    db.insert(1, 1, b"a")?;
    db.insert(2, 1, b"b")?;
    assert_eq!(feed.try_next()?, None);
    peer.sync()?;
    assert_eq!(feed.try_next()?, Some(Event::ResyncRequired));
    assert_eq!(feed.try_next()?, None);
    feed.resync()?;
    assert_eq!(
        feed.try_next()?,
        Some(Event::Initial {
            revision: 2,
            rows: page(&peer.snapshot())?
        })
    );
    Ok(())
}

#[test]
fn tcp_peer_replays_intermediate_revisions_and_retries_an_offline_miss() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::open(dir.0.join("db"), 1 << 20)?;
    let segments = dir.0.join("segments");
    db.insert(1, 1, b"a")?;
    db.insert(2, 1, b"b")?;
    db.checkpoint(&segments)?;
    let server = SegmentServer::start(&segments)?;
    let peer = RemotePeer::connect(server.addr(), &dir.0.join("peer"), 1024)?;
    let mut feed = peer.subscribe(4, |v| {
        let mut rows: Vec<_> = v
            .ids(1, None, 2)?
            .into_iter()
            .map(|id| Ok((id, v.get(id)?.unwrap().body)))
            .collect::<Result<_>>()?;
        rows.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(rows)
    })?;
    assert!(matches!(
        feed.try_next()?,
        Some(Event::Initial { revision: 2, .. })
    ));
    db.update(1, 1, 1, b"c")?;
    db.delete(2, 2)?;
    db.publish(&segments)?;
    assert_eq!(feed.try_next()?, None);
    peer.sync()?;
    peer.set_online(false);
    assert!(feed.try_next().is_err());
    assert_eq!(feed.revision(), 2);
    peer.set_online(true);
    assert_eq!(
        feed.try_next()?,
        Some(Event::Delta {
            revision: 3,
            changes: vec![
                RowChange::Moved {
                    from: 1,
                    to: 0,
                    key: 2
                },
                RowChange::Changed {
                    position: 1,
                    key: 1,
                    value: b"c".to_vec()
                }
            ]
        })
    );
    assert_eq!(
        feed.try_next()?,
        Some(Event::Delta {
            revision: 4,
            changes: vec![RowChange::Removed {
                position: 0,
                key: 2
            }]
        })
    );
    db.checkpoint(&segments)?;
    peer.sync()?;
    assert_eq!(feed.try_next()?, None);
    Ok(())
}

#[test]
fn oversized_pages_are_rejected_and_mixed_edits_apply_in_order() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::open(dir.0.join("db"), 1 << 20)?;
    assert!(
        db.subscribe(8, |_| Ok((0..4097).map(|id| (id, ())).collect()))
            .is_err()
    );
    let mut feed = db.subscribe(1, |view| {
        Ok(match view.revision() {
            0 => vec![(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e")],
            _ => vec![(5, "new"), (7, "x"), (2, "b"), (1, "a")],
        })
    })?;
    let Some(Event::Initial { mut rows, .. }) = feed.try_next()? else {
        panic!()
    };
    db.insert(1, 1, b"edit")?;
    let Some(Event::Delta { changes, .. }) = feed.try_next()? else {
        panic!()
    };
    for change in changes {
        match change {
            RowChange::Removed { position, key } => assert_eq!(rows.remove(position).0, key),
            RowChange::Moved { from, to, key } => {
                let row = rows.remove(from);
                assert_eq!(row.0, key);
                rows.insert(to, row);
            }
            RowChange::Added {
                position,
                key,
                value,
            } => rows.insert(position, (key, value)),
            RowChange::Changed {
                position,
                key,
                value,
            } => {
                assert_eq!(rows[position].0, key);
                rows[position].1 = value;
            }
        }
    }
    assert_eq!(rows, [(5, "new"), (7, "x"), (2, "b"), (1, "a")]);
    Ok(())
}
