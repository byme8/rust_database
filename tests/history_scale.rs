#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, MAX_RECORD, RemotePeer, Result, SegmentServer};
use std::time::Instant;

const BUDGET: usize = 16 * 1024 * 1024;

// Opt-in because this writes over 10 GiB and opens loopback sockets.
#[test]
#[ignore = "large disk workload"]
fn long_history_fixed_active_set() -> Result<()> {
    let files = Fixture::new()?;
    let db_path = files.0.join("database");
    let mut revision = 0;
    let mut body = vec![42; MAX_RECORD];
    for gib in [1u64, 10] {
        let db = Database::open(&db_path, BUDGET)?;
        let start = Instant::now();
        let previous = revision;
        for i in previous..gib * 1024 {
            body[..8].copy_from_slice(&i.to_be_bytes());
            revision = if revision == 0 {
                db.insert(7, 1, &body)?
            } else {
                db.update(7, revision, 1, &body)?
            };
        }
        eprintln!("{gib} GiB writer ready after {:?}", start.elapsed());
        let path = files.0.join(format!("segments-{gib}"));
        db.checkpoint(&path)?;
        drop(db);
        let server = SegmentServer::start(&path)?;
        let cache = files.0.join(format!("reader-{gib}"));
        let start = Instant::now();
        let peer = RemotePeer::connect(server.addr(), &cache, BUDGET)?;
        let open = start.elapsed();
        assert_eq!(peer.fetches(), 0);
        let view = peer.snapshot();
        let start = Instant::now();
        assert_eq!(view.ids(1, None, 10)?, [7]);
        assert_eq!(view.get(7)?.unwrap().body, body);
        let cold = start.elapsed();
        let requests = peer.fetches();
        assert_eq!(requests, 2);
        let start = Instant::now();
        for _ in 0..100 {
            assert_eq!(view.get(7)?.unwrap().version, revision);
        }
        let warm = start.elapsed() / 100;
        assert_eq!(peer.fetches(), requests);
        eprintln!(
            "{gib} GiB peer open {open:?}, cold IDs + record {cold:?}, warm mean {warm:?}, blocks {requests}"
        );
    }
    Ok(())
}
