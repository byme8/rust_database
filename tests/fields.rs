#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{
    Database, Entity, Id, Index, PublishedSnapshot, RemotePeer, Result, SegmentServer,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Member(String, String);
impl Entity for Member {
    const NAME: &'static str = "members";
    const INDEXES: &'static [Index<Self>] = &[
        Index::unique("email", |m| m.0.to_ascii_lowercase().into_bytes()),
        Index::new("team", |m| m.1.as_bytes().to_vec()),
    ];
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(bincode::serialize(self)?)
    }
    fn decode(b: &[u8]) -> Result<Self> {
        Ok(bincode::deserialize(b)?)
    }
}
fn member(email: &str, team: &str) -> Member {
    Member(email.into(), team.into())
}

#[test]
fn unique_swaps_rollback_deletion_and_published_history() -> Result<()> {
    let f = Fixture::new()?;
    let path = f.0.join("db");
    let segments = f.0.join("segments");
    let open = || Database::builder().collection::<Member>().open(&path);
    let db = open()?;
    let (initial, (a, b)) = db.transaction_with(|tx| {
        let mut m = tx.collection::<Member>()?;
        Ok((
            m.create(0, &member("A", "red"))?,
            m.create(0, &member("B", "red"))?,
        ))
    })?;
    db.checkpoint(&segments)?;
    let server = SegmentServer::start(&segments)?;
    let remote = RemotePeer::connect(server.addr(), &f.0.join("peer"), 65536)?;
    let peer = db.peer(65536)?;
    let old = peer.snapshot();
    assert_eq!(old.lookup::<Member>("team", "red", None, 1)?, [a]);
    assert_eq!(old.lookup::<Member>("team", "red", Some(a), 1)?, [b]);
    assert!(old.lookup::<Member>("missing", "red", None, 1).is_err());
    assert_eq!(peer.stats().body_reads, 0);
    peer.set_online(false);
    assert_eq!(old.lookup::<Member>("team", "red", None, 2)?, [a, b]);
    peer.set_online(true);
    assert_eq!(old.find_unique::<Member>("email", "b")?.unwrap().0, b);
    assert!(old.find_unique::<Member>("team", "red").is_err());
    assert!(old.find_unique::<Member>("email", "absent")?.is_none());
    assert!(
        db.transaction(|tx| {
            let mut m = tx.collection::<Member>()?;
            m.update(a.raw(), initial, 0, &member("c", "blue"))?;
            m.create(0, &member("b", "green"))?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(peer.sync()?, initial);
    assert!(
        db.collection::<Member>()?
            .create(0, &member("a", "blue"))
            .is_err()
    );
    let swapped = db.transaction(|tx| {
        let mut m = tx.collection::<Member>()?;
        m.update(a.raw(), initial, 0, &member("B", "blue"))?;
        m.update(b.raw(), initial, 0, &member("A", "red"))
    })?;
    peer.sync()?;
    assert_eq!(
        peer.snapshot().lookup::<Member>("email", "a", None, 2)?,
        [b]
    );
    assert_eq!(old.lookup::<Member>("email", "a", None, 2)?, [a]);
    let (last, c) = db.transaction_with(|tx| {
        let mut m = tx.collection::<Member>()?;
        let c = m.create(0, &member("a", "green"))?;
        m.delete(b, swapped)?;
        Ok(c)
    })?;
    assert_eq!(c.raw(), 3);
    db.publish(&segments)?;
    assert_eq!(remote.sync()?, last);
    db.checkpoint(&segments)?;
    for v in [
        remote.snapshot(),
        PublishedSnapshot::open_local(&segments, 0)?,
    ] {
        assert_eq!(v.find_unique::<Member>("email", "a")?.unwrap().0, c);
        assert!(v.find_unique::<Member>("team", "green").is_err());
        assert_eq!(v.lookup::<Member>("email", "a", None, 2)?, [c]);
        assert!(v.lookup::<Member>("team", "red", None, 2)?.is_empty());
        assert_eq!(
            v.snapshot_at(initial)?
                .lookup::<Member>("team", "red", None, 2)?,
            [a, b]
        );
        assert_eq!(
            v.snapshot_at(swapped)?
                .lookup::<Member>("email", "a", None, 2)?,
            [b]
        );
    }
    drop((old, peer, db));
    let db = open()?;
    assert!(
        db.collection::<Member>()?
            .create(0, &member("A", "new"))
            .is_err()
    );
    assert_eq!(
        db.peer(0)?
            .snapshot()
            .lookup::<Member>("email", "a", None, 1)?,
        [c]
    );
    Ok(())
}

#[test]
fn exactly_one_racing_unique_insert_wins() -> Result<()> {
    let f = Fixture::new()?;
    let db = Database::builder()
        .collection::<Member>()
        .open(f.0.join("db"))?;
    let wins = std::thread::scope(|s| {
        let writers: Vec<_> = (0..8)
            .map(|_| s.spawn(|| db.collection::<Member>()?.create(0, &member("same", "dev"))))
            .collect();
        writers
            .into_iter()
            .filter_map(|w| w.join().unwrap().ok())
            .collect::<Vec<_>>()
    });
    assert_eq!(wins, [Id::new(1)]);
    assert_eq!(db.peer(0)?.snapshot().revision(), 1);
    Ok(())
}

#[test]
fn pagination_across_pages_and_schema_mismatch() -> Result<()> {
    struct Changed;
    impl Entity for Changed {
        const NAME: &'static str = Member::NAME;
        fn codec_id() -> &'static str {
            Member::codec_id()
        }
        fn encode(&self) -> Result<Vec<u8>> {
            unreachable!()
        }
        fn decode(_: &[u8]) -> Result<Self> {
            Ok(Self)
        }
    }
    let f = Fixture::new()?;
    let path = f.0.join("db");
    let db = Database::builder().collection::<Member>().open(&path)?;
    assert!(
        db.transaction(|tx| {
            let mut m = tx.collection::<Member>()?;
            m.create(0, &member("x", ""))?;
            m.create(0, &member("X", ""))?;
            Ok(())
        })
        .is_err()
    );
    db.transaction(|tx| {
        for i in 0..133 {
            tx.collection::<Member>()?
                .create(0, &member(&i.to_string(), ""))?;
        }
        Ok(())
    })?;
    let expected: Vec<Id<Member>> = (64..=133).map(Id::new).collect();
    let view = db.peer(0)?.snapshot();
    assert_eq!(
        view.lookup::<Member>("team", "", Some(Id::new(63)), 90)?,
        expected
    );
    let path2 = f.0.join("pub");
    db.publish(&path2)?;
    let published = PublishedSnapshot::open_local(path2, 0)?;
    assert_eq!(
        published.lookup::<Member>("team", "", Some(Id::new(63)), 90)?,
        expected
    );
    assert!(published.resolve(Id::<Changed>::new(1))?.is_some());
    assert!(published.lookup::<Changed>("team", "", None, 1).is_err());
    drop((view, db));
    assert!(
        Database::builder()
            .collection::<Changed>()
            .open(path)
            .is_err()
    );
    Ok(())
}
