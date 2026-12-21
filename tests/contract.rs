#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, RemotePeer, Result, SegmentServer};

macro_rules! text_entity {
    ($type:ident, $name:literal) => {
        struct $type(String);
        impl Entity for $type {
            const NAME: &'static str = $name;
            fn encode(&self) -> Result<Vec<u8>> {
                Ok(self.0.clone().into_bytes())
            }
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self(String::from_utf8(bytes.to_vec())?))
            }
        }
    };
}

text_entity!(Note, "notes");
text_entity!(Memo, "memos");

#[test]
#[ignore = "BROKEN: no schema is stored, so a renamed collection opens empty"]
fn opening_without_a_stored_collection_is_rejected() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("database");
    let db = Database::builder().collection::<Note>().open(&path)?;
    db.collection::<Note>()?.create(0, &Note("kept".into()))?;
    drop(db);
    let renamed = Database::builder().collection::<Memo>().open(&path);
    assert!(renamed.is_err(), "stored notes were silently ignored");
    Ok(())
}

#[test]
#[ignore = "BROKEN: remote peers do not know which collections exist"]
fn unknown_collection_is_an_error_on_both_peers() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("segments");
    let db = Database::builder()
        .collection::<Note>()
        .open(files.0.join("database"))?;
    db.collection::<Note>()?.create(0, &Note("kept".into()))?;
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let remote = RemotePeer::connect(server.addr(), &files.0.join("peer"), 0)?;
    assert!(db.peer(0)?.snapshot().collection_by_name("typo").is_err());
    assert!(
        remote.snapshot().get_raw("typo", 1).is_err(),
        "remote peer reports a missing collection as a missing record"
    );
    Ok(())
}

#[test]
#[ignore = "BROKEN: index cache keys include the snapshot revision"]
fn unrelated_commit_keeps_cached_lookups_warm() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::open(files.0.join("database"), 1 << 20)?;
    db.insert(1, 0, b"cached")?;
    let peer = db.peer(1 << 20)?;
    peer.snapshot().get(1)?;
    let warm = peer.stats().index_reads;
    db.insert(2, 5, b"unrelated")?;
    peer.sync()?;
    peer.snapshot().get(1)?;
    assert_eq!(peer.stats().index_reads, warm);
    Ok(())
}

#[test]
#[ignore = "BROKEN: connect requires a running server even with cached data"]
fn peer_with_cached_data_starts_while_the_server_is_down() -> Result<()> {
    let files = Fixture::new()?;
    let (path, cache) = (files.0.join("segments"), files.0.join("peer"));
    let db = Database::open(files.0.join("database"), 1 << 20)?;
    db.insert(1, 0, b"cached")?;
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let addr = server.addr();
    {
        let peer = RemotePeer::connect(addr, &cache, 0)?;
        assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"cached");
    }
    drop(server);
    let peer = RemotePeer::connect(addr, &cache, 0)?;
    assert_eq!(peer.snapshot().get(1)?.unwrap().body, b"cached");
    Ok(())
}
