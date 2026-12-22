#[allow(dead_code)]
mod common;
use common::Fixture;
use rust_database::{Database, Entity, Id, Index, PublishedSnapshot, Result};

macro_rules! schema {
    ($name:ident,$codec:literal,$indexes:expr) => {
        struct $name(u64);
        impl Entity for $name {
            const NAME: &'static str = "events";
            fn codec_id() -> &'static str {
                $codec
            }
            const INDEXES: &'static [Index<Self>] = $indexes;
            fn encode(&self) -> Result<Vec<u8>> {
                Ok(self.0.to_be_bytes().to_vec())
            }
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(Self(u64::from_be_bytes(bytes.try_into()?)))
            }
        }
    };
}

schema!(
    Old,
    "events-v1",
    &[Index::new("old", |e| e.0.to_be_bytes().to_vec())]
);
schema!(
    New,
    "events-v1",
    &[
        Index::unique("key", |e| e.0.to_be_bytes().to_vec()),
        Index::descending("latest", |e| (0, e.0))
    ]
);
schema!(Invalid, "events-v2", &[]);

#[test]
fn migrate_in_steps_while_keeping_old_schema_usable() -> Result<()> {
    let f = Fixture::new()?;
    let path = f.0.join("db");
    let segments = f.0.join("segments");
    let old = || Database::builder().collection::<Old>();
    let new = || Database::builder().collection::<New>();
    let db = old().open(&path)?;
    let c = db.collection::<Old>()?;
    let first = c.create(0, &Old(10))?;
    c.update(first.raw(), 1, 0, &Old(20))?;
    c.create(0, &Old(30))?;
    db.publish(&segments)?;
    drop(db);
    assert!(
        Database::builder()
            .collection::<Invalid>()
            .migrate_indexes(&path, 10)
            .is_err()
    );
    assert!(!new().migrate_indexes(&path, 1)?);
    assert!(new().open(&path).is_err());
    let db = old().open(&path)?;
    let v = db.peer(0)?.snapshot();
    assert_eq!(
        v.lookup::<Old>("old", 20u64.to_be_bytes(), None, 1)?,
        [first]
    );
    db.collection::<Old>()?.delete(first, 2)?;
    drop((db, v));
    assert!(!new().migrate_indexes(&path, 2)?);
    assert!(new().migrate_indexes(&path, 1)?);
    assert!(new().migrate_indexes(&path, 1)?);
    assert!(old().open(&path).is_err());
    let db = new().open(&path)?;
    let p = db.peer(0)?;
    assert_eq!(
        p.snapshot_at(3)?.range::<New>("latest", 0, .., None, 10)?,
        [(30, Id::new(2)), (20, Id::new(1))]
    );
    assert_eq!(
        p.snapshot_at(1)?
            .lookup::<New>("key", 10u64.to_be_bytes(), None, 1)?,
        [Id::new(1)]
    );
    assert!(
        p.snapshot_at(2)?
            .lookup::<New>("key", 10u64.to_be_bytes(), None, 1)?
            .is_empty()
    );
    assert!(
        p.snapshot()
            .lookup::<New>("key", 20u64.to_be_bytes(), None, 1)?
            .is_empty()
    );
    assert!(db.collection::<New>()?.create(0, &New(30)).is_err());
    db.collection::<New>()?.create(0, &New(20))?;
    db.publish(&segments)?;
    assert_eq!(
        PublishedSnapshot::open_local(segments, 0)?.lookup::<New>(
            "key",
            30u64.to_be_bytes(),
            None,
            2
        )?,
        [Id::new(2)]
    );
    Ok(())
}

#[test]
fn uniqueness_failure_leaves_previous_indexes_intact() -> Result<()> {
    let f = Fixture::new()?;
    let path = f.0.join("db");
    let old = || Database::builder().collection::<Old>().open(&path);
    let db = old()?;
    db.collection::<Old>()?.create(0, &Old(1))?;
    db.collection::<Old>()?.create(0, &Old(1))?;
    drop(db);
    let migrate = || {
        Database::builder()
            .collection::<New>()
            .migrate_indexes(&path, 1)
    };
    assert!(!migrate()?);
    assert!(migrate().is_err());
    let db = old()?;
    assert_eq!(
        db.peer(0)?
            .snapshot()
            .lookup::<Old>("old", 1u64.to_be_bytes(), None, 3)?
            .len(),
        2
    );
    Ok(())
}
