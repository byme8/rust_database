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

text_entity!(OtherNote, "notes");

#[test]
fn same_collection_with_another_codec_is_rejected() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let db = Database::builder().collection::<Note>().open(&path)?;
    let id = db.collection::<Note>()?.create(1, &Note("a".into()))?;
    let published = files.0.join("published");
    db.publish(&published)?;
    let view = rust_database::PublishedSnapshot::open_local(&published, 0)?;
    assert!(
        view.resolve(rust_database::Id::<OtherNote>::new(id.raw()))
            .is_err()
    );
    drop(db);
    assert!(
        Database::builder()
            .collection::<OtherNote>()
            .open(path)
            .is_err()
    );
    Ok(())
}

#[test]
fn delete_retracts_memberships_without_rewriting_history() -> Result<()> {
    use rust_database::{
        PublishedSnapshot,
        discussion::{Author, AuthorKind, Thread},
    };
    let files = Fixture::new()?;
    let path = files.0.join("db");
    let published = files.0.join("segments");
    let open = || {
        Database::builder()
            .collection::<Author>()
            .collection::<Thread>()
            .open(&path)
    };
    let db = open()?;
    let person = Author {
        name: "A".into(),
        kind: AuthorKind::Human,
    };
    let author = db.collection::<Author>()?.create(1, &person)?;
    let topic = Thread {
        title: "Read me".into(),
        creator: author,
    };
    let thread = db.collection::<Thread>()?.create(7, &topic)?;
    let peer = db.peer(65536)?;
    let old = peer.snapshot();
    let before = db.checkpoint(&published)?;
    let server = SegmentServer::start(&published)?;
    let remote = RemotePeer::connect(server.addr(), &files.0.join("cache"), 65536)?;
    assert_eq!(old.resolve(author)?, Some(person.clone()));
    assert_eq!(
        old.related::<Thread, _>("creator", author, None, 5)?,
        [thread]
    );
    assert_eq!(old.collection::<Thread>()?.ids(7, None, 5)?, [thread.raw()]);
    assert!(db.collection::<Author>()?.delete(author, 1).is_err());
    assert!(db.collection::<Thread>()?.delete(thread, 1).is_err());
    assert_eq!(peer.sync()?, before);
    let after = db.transaction(|tx| {
        tx.collection::<Author>()?.delete(author, 1)?;
        tx.collection::<Thread>()?.delete(thread, 2)
    })?;
    assert_eq!(after, before + 1);
    assert!(db.collection::<Thread>()?.create(7, &topic).is_err());
    assert!(
        db.collection::<Author>()?
            .insert(author.raw(), 1, &person)
            .is_err()
    );
    assert_eq!(peer.sync()?, after);
    assert_eq!(peer.snapshot().resolve(author)?, None);
    assert!(
        peer.snapshot()
            .collection::<Thread>()?
            .ids(7, None, 5)?
            .is_empty()
    );
    assert!(
        peer.snapshot()
            .related::<Thread, _>("creator", author, None, 5)?
            .is_empty()
    );
    assert_eq!(
        peer.snapshot_at(before)?.resolve(thread)?,
        Some(topic.clone())
    );
    assert!(peer.snapshot_at(after + 1).is_err());
    db.publish(&published)?;
    remote.sync()?;
    db.checkpoint(&published)?;
    for view in [
        remote.snapshot(),
        PublishedSnapshot::open_local(&published, 65536)?,
    ] {
        assert_eq!(view.commit_micros(), db.commit_micros(after)?);
        assert_eq!(
            view.snapshot_at(before)?.commit_micros(),
            db.commit_micros(before)?
        );
        assert_eq!(view.resolve(author)?, None);
        assert_eq!(view.resolve(thread)?, None);
        assert!(view.collection_ids(Thread::NAME, 7, None, 5)?.is_empty());
        assert!(
            view.related::<Thread, _>("creator", author, None, 5)?
                .is_empty()
        );
        assert_eq!(
            view.snapshot_at(before)?.resolve(thread)?,
            Some(topic.clone())
        );
    }
    let time = db.commit_micros(after)?.unwrap();
    assert!(time >= db.commit_micros(before)?.unwrap());
    drop((old, peer, db));
    let db = open()?;
    assert_eq!(db.revision_at_micros(time)?, Some(after));
    assert_eq!(db.revision_at_micros(0)?, None);
    assert_eq!(db.commit_micros(after + 1)?, None);
    assert_eq!(db.collection::<Thread>()?.get(thread.raw())?, None);
    assert!(db.collection::<Author>()?.create(1, &person)?.raw() > author.raw());
    Ok(())
}

#[test]
fn offline_snapshot_can_fetch_after_reconnect() -> Result<()> {
    let files = Fixture::new()?;
    let (path, cache) = (files.0.join("segments"), files.0.join("peer"));
    let db = Database::open(files.0.join("database"), 1 << 20)?;
    db.insert(1, 0, b"first")?;
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    drop(RemotePeer::connect(server.addr(), &cache, 0)?);
    drop(server);
    let peer = RemotePeer::offline(&cache, 0)?;
    let old = peer.snapshot();
    assert!(old.get(1).is_err());
    db.delete(1, 1)?;
    db.publish(&path)?;
    let server = SegmentServer::start(&path)?;
    assert_eq!(peer.reconnect(server.addr())?, 2);
    assert_eq!(old.get(1)?.unwrap().body, b"first");
    assert_eq!(peer.snapshot().get(1)?, None);
    Ok(())
}
