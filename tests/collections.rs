#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Result};

#[derive(Debug, PartialEq)]
struct User(String);
#[derive(Debug, PartialEq)]
struct Task(String);

macro_rules! entity {
    ($ty:ident, $name:literal) => {
        impl Entity for $ty {
            const NAME: &'static str = $name;
            fn encode(&self) -> Result<Vec<u8>> {
                Ok(self.0.as_bytes().to_vec())
            }
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self(String::from_utf8(bytes.to_vec())?))
            }
        }
    };
}
entity!(User, "users");
entity!(Task, "tasks");

#[test]
fn equal_ids_and_groups_are_independent_across_snapshots_and_reopen() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("board");
    {
        let db = Database::builder()
            .collection::<User>()
            .collection::<Task>()
            .open(&path)?;
        let initial = db.transaction(|tx| {
            tx.collection::<User>()?
                .insert(7, 1, &User("Alex".into()))?;
            tx.collection::<Task>()?
                .insert(7, 1, &Task("Publish".into()))?;
            Ok(())
        })?;
        let peer = db.peer(8192)?;
        let old = peer.snapshot();
        assert_eq!(old.revision(), initial);
        assert_eq!(old.collection::<User>()?.get(7)?, Some(User("Alex".into())));
        assert_eq!(
            old.collection::<Task>()?.get(7)?,
            Some(Task("Publish".into()))
        );
        assert!(old.get(7)?.is_none());
        let moved = db
            .collection::<Task>()?
            .update(7, initial, 2, &Task("Done".into()))?;
        assert_eq!(peer.sync()?, moved);
        let now = peer.snapshot();
        assert_eq!(now.collection::<User>()?.ids(1, None, 10)?, [7]);
        assert!(now.collection::<Task>()?.ids(1, None, 10)?.is_empty());
        assert_eq!(old.collection::<Task>()?.ids(1, None, 10)?, [7]);
        assert_eq!(
            now.collection_by_name("tasks")?.get_raw(7)?.unwrap().body,
            b"Done"
        );
    }
    let db = Database::builder()
        .collection::<Task>()
        .collection::<User>()
        .open(path)?;
    let view = db.peer(8192)?.snapshot();
    assert_eq!(
        view.collection::<User>()?.get(7)?,
        Some(User("Alex".into()))
    );
    assert_eq!(view.collection::<Task>()?.ids(2, None, 10)?, [7]);
    assert!(view.collection_by_name("missing").is_err());
    Ok(())
}

#[test]
fn conflicting_batch_rolls_back_all_collections() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<Task>()
        .collection::<User>()
        .open(files.0.join("board"))?;
    let rev = db
        .collection::<Task>()?
        .insert(1, 1, &Task("first".into()))?;
    assert!(
        db.transaction(|tx| {
            tx.collection::<User>()?
                .insert(1, 1, &User("Alex".into()))?;
            tx.collection::<Task>()?
                .insert(1, 1, &Task("duplicate".into()))?;
            Ok(())
        })
        .is_err()
    );
    let view = db.peer(8192)?.snapshot();
    assert_eq!(view.revision(), rev);
    assert!(view.collection::<User>()?.get(1)?.is_none());
    assert!(view.collection::<User>()?.ids(1, None, 10)?.is_empty());
    assert_eq!(
        view.collection::<Task>()?.get(1)?,
        Some(Task("first".into()))
    );
    Ok(())
}

#[test]
fn registration_and_offline_coverage_are_scoped_by_collection() -> Result<()> {
    let files = Fixture::new()?;
    let path = files.0.join("board");
    assert!(
        Database::builder()
            .collection::<User>()
            .collection::<User>()
            .open(&path)
            .is_err()
    );
    let db = Database::builder()
        .collection::<User>()
        .collection::<Task>()
        .open(&path)?;
    let version = db.transaction(|tx| {
        tx.collection::<User>()?
            .insert(7, 1, &User("Alex".into()))?;
        tx.collection::<Task>()?.insert(7, 1, &Task("draft".into()))
    })?;
    let peer = db.peer(8192)?;
    let view = peer.snapshot();
    let users = view.collection::<User>()?;
    let tasks = view.collection::<Task>()?;
    assert_eq!(
        users.get_versioned(7)?,
        Some((version, User("Alex".into())))
    );
    assert_eq!(users.ids(1, None, 10)?, [7]);
    peer.set_online(false);
    assert!(tasks.get(7).is_err());
    assert!(tasks.ids(1, None, 10).is_err());
    assert_eq!(users.get(7)?, Some(User("Alex".into())));
    peer.set_online(true);
    assert_eq!(tasks.get(7)?, Some(Task("draft".into())));
    assert_eq!(peer.stats().body_reads, 2);
    Ok(())
}

#[test]
fn typed_batch_update_is_visible_at_one_revision() -> Result<()> {
    let files = Fixture::new()?;
    let db = Database::builder()
        .collection::<User>()
        .collection::<Task>()
        .open(files.0.join("board"))?;
    let u = db
        .collection::<User>()?
        .insert(7, 1, &User("Alex".into()))?;
    let t = db
        .collection::<Task>()?
        .insert(7, 1, &Task("draft".into()))?;
    let peer = db.peer(8192)?;
    let old = peer.snapshot();
    let revision = db.transaction(|tx| {
        tx.collection::<User>()?
            .update(7, u, 2, &User("Sam".into()))?;
        tx.collection::<Task>()?
            .update(7, t, 3, &Task("done".into()))
    })?;
    assert_eq!(peer.sync()?, revision);
    let now = peer.snapshot();
    assert_eq!(
        now.collection::<User>()?.get_versioned(7)?,
        Some((revision, User("Sam".into())))
    );
    assert_eq!(
        now.collection::<Task>()?.get_versioned(7)?,
        Some((revision, Task("done".into())))
    );
    assert_eq!(old.collection::<User>()?.get(7)?, Some(User("Alex".into())));
    assert_eq!(
        old.collection::<Task>()?.get(7)?,
        Some(Task("draft".into()))
    );
    Ok(())
}
