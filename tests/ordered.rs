#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Index, RemotePeer, Result, SegmentServer};
struct Topic(u64, u64);
impl Entity for Topic {
    const NAME: &'static str = "topics";
    const INDEXES: &'static [Index<Self>] = &[
        Index::descending("latest", |t| (t.0, t.1)),
        Index::ascending("time", |t| (0, t.1)),
    ];
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(bincode::serialize(&(self.0, self.1))?)
    }
    fn decode(b: &[u8]) -> Result<Self> {
        let (a, b) = bincode::deserialize(b)?;
        Ok(Self(a, b))
    }
}
#[test]
fn ordered_pages_and_moves() -> Result<()> {
    let dir = Fixture::new()?;
    let db = Database::builder()
        .collection::<Topic>()
        .open(dir.0.join("db"))?;
    db.transaction(|tx| {
        for i in 0..140 {
            tx.collection::<Topic>()?
                .insert(i, 0, &Topic(i % 2, i / 4))?;
        }
        tx.collection::<Topic>()?
            .insert(u64::MAX, 0, &Topic(0, u64::MAX))
    })?;
    let path = dir.0.join("pub");
    db.checkpoint(&path)?;
    let server = SegmentServer::start(&path)?;
    let remote = RemotePeer::connect(server.addr(), &dir.0.join("peer"), 65536)?;
    let peer = db.peer(65536)?;
    let old = peer.snapshot();
    let page = old.range::<Topic>("latest", 0, .., None, 2)?;
    assert_eq!(page, [(u64::MAX, Id::new(u64::MAX)), (34, Id::new(136))]);
    assert_eq!(
        old.range::<Topic>("latest", 0, .., Some(page[1]), 1)?,
        [(34, Id::new(138))]
    );
    assert_eq!(peer.stats().body_reads, 0);
    db.transaction(|tx| {
        let mut topics = tx.collection::<Topic>()?;
        topics.update(136, 1, 0, &Topic(1, 45))?;
        topics.delete(Id::new(138), 1)?;
        topics.update(0, 1, 0, &Topic(0, 44))
    })?;
    db.publish(&path)?;
    peer.sync()?;
    remote.sync()?;
    let view = peer.snapshot();
    let all = view.range::<Topic>("latest", 0, .., None, 200)?;
    assert_eq!(all.len(), 69);
    assert_eq!(all[1], (44, Id::new(0)));
    assert_eq!(
        remote
            .snapshot()
            .range::<Topic>("latest", 0, .., None, 200)?,
        all
    );
    assert_eq!(
        remote
            .snapshot_at(1)?
            .range::<Topic>("latest", 0, .., None, 2)?,
        page
    );
    assert_eq!(view.range::<Topic>("time", 0, 32..34, None, 100)?.len(), 8);
    assert_eq!(
        remote
            .snapshot()
            .range::<Topic>("latest", 0, 32..=34, None, 100)?
            .len(),
        4
    );
    assert!(view.range::<Topic>("time", 0, 0..0, None, 1)?.is_empty());
    assert_eq!(view.range::<Topic>("time", 0, .., None, 200)?.len(), 140);
    Ok(())
}
