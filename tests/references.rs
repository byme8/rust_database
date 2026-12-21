#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Id, Result, discussion::*};

#[test]
fn forward_batch_references_reassignment_and_cached_reverse_pages() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Thread>()
        .collection::<Author>()
        .open(files.0.join("refs"))?;
    let a = Id::new(1);
    let b = Id::new(2);
    let create = |creator| Thread {
        title: "Topic".into(),
        creator,
    };
    let first = db.transaction(|tx| {
        tx.collection::<Thread>()?.insert(7, 0, &create(a))?;
        for (id, name) in [(a, "A"), (b, "B")] {
            tx.collection::<Author>()?.insert(
                id.raw(),
                0,
                &Author {
                    name: name.into(),
                    kind: AuthorKind::Human,
                },
            )?;
        }
        Ok(())
    })?;
    let peer = db.peer(4096)?;
    let old = peer.snapshot();
    let threads =
        |view: &rust_database::Snapshot, id| view.related::<Thread, _>("creator", id, None, 5);
    let moved = db.collection::<Thread>()?.update(7, first, 0, &create(b))?;
    assert_eq!(peer.sync()?, moved);
    let new = peer.snapshot();
    assert_eq!(threads(&old, a)?, [Id::new(7)]);
    assert!(threads(&old, b)?.is_empty());
    assert!(threads(&new, a)?.is_empty());
    assert_eq!(threads(&new, b)?, [Id::new(7)]);
    let stats = peer.stats();
    assert_eq!(stats.body_reads, 0);
    peer.set_online(false);
    assert_eq!(threads(&new, b)?, [Id::new(7)]);
    assert_eq!(peer.stats(), stats);
    assert!(new.related::<Thread, _>("other", b, None, 5).is_err());
    peer.set_online(true);
    assert!(
        db.collection::<Thread>()?
            .update(7, moved, 0, &create(Id::new(99)))
            .is_err()
    );
    assert_eq!(peer.sync()?, moved);
    let cold = db.peer(0)?.snapshot();
    assert_eq!(threads(&cold, b)?, [Id::new(7)]);
    assert_eq!(cold.resolve::<Thread>(Id::new(7))?.unwrap().creator, b);
    Ok(())
}
