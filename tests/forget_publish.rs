#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Event, Result, Snapshot};

const OVERTAKEN: &str =
    "publication is older than the forgotten history: publish to a new directory";

fn open(files: &Fixture) -> Result<Database> {
    Database::open(files.0.join("db"), 1 << 20)
}

fn page(view: &Snapshot) -> Result<Vec<(u64, Vec<u8>)>> {
    view.ids(1, None, 10)?
        .into_iter()
        .map(|id| Ok((id, view.get(id)?.unwrap().body)))
        .collect()
}

fn initial(revision: u64, body: &[u8]) -> Option<Event<u64, Vec<u8>>> {
    Some(Event::Initial {
        revision,
        rows: vec![(1, body.to_vec())],
    })
}

// TEST_POINT: an incremental publication over forgotten revisions would leave records out.
#[test]
fn publishing_to_a_directory_older_than_the_floor_fails() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let directory = files.0.join("published");
    let first = db.insert(1, 1, b"a")?;
    db.publish(&directory)?;
    let second = db.update(1, first, 1, b"b")?;
    let head = db.update(1, second, 1, b"c")?;
    db.forget_before(head)?;
    for result in [db.publish(&directory), db.checkpoint(&directory)] {
        let error = result.err().ok_or("published over a gap")?;
        assert_eq!(error.to_string(), OVERTAKEN);
    }
    Ok(())
}

// TEST_POINT: a subscription cannot replay revisions that are gone.
#[test]
fn subscription_below_the_floor_asks_for_a_resync() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"a")?;
    let mut feed = db.subscribe(100, page)?;
    assert_eq!(feed.try_next()?, initial(first, b"a"));
    let second = db.update(1, first, 1, b"b")?;
    let head = db.update(1, second, 1, b"c")?;
    db.forget_before(head)?;
    assert_eq!(feed.try_next()?, Some(Event::ResyncRequired));
    feed.resync()?;
    assert_eq!(feed.try_next()?, initial(head, b"c"));
    Ok(())
}

// TEST_POINT: a subscription on a peer sees only what the peer has synced, also when resyncing.
#[test]
fn peer_subscription_below_the_floor_resyncs_after_a_sync() -> Result<()> {
    let files = Fixture::new()?;
    let db = open(&files)?;
    let first = db.insert(1, 1, b"a")?;
    let peer = db.peer(0)?;
    let mut feed = peer.subscribe(100, page)?;
    assert_eq!(feed.try_next()?, initial(first, b"a"));
    let second = db.update(1, first, 1, b"b")?;
    peer.sync()?;
    let head = db.update(1, second, 1, b"c")?;
    db.forget_before(head)?;
    assert_eq!(feed.try_next()?, Some(Event::ResyncRequired));
    assert!(feed.resync().is_err());
    peer.sync()?;
    feed.resync()?;
    assert_eq!(feed.try_next()?, initial(head, b"c"));
    Ok(())
}
