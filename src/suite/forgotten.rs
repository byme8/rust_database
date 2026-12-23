use super::{Scratch, forgetting::Item};
use crate::{
    Database, Entity, Id, Index, Result, index_store::publication::Publication, segments::Disk,
};
use std::{path::Path, time::Duration};

const OVERTAKEN: &str =
    "publication is older than the forgotten history: publish to a new directory";

fn item(owner: Option<u64>, code: u64) -> Item {
    Item {
        owner,
        code,
        rank: code,
    }
}

fn open(path: &Path) -> Result<Database> {
    Database::builder().collection::<Item>().open(path)
}

fn history(db: &Database) -> Result<u64> {
    let items = db.collection::<Item>()?;
    for code in 0..3 {
        items.create(code, &item(None, code))?;
    }
    items.update(2, 2, 0, &item(Some(1), 7))?;
    items.update(2, 4, 2, &item(Some(3), 8))?;
    items.update(1, 1, 0, &item(None, 9))?;
    items.delete(Id::new(2), 5)?;
    items.update(3, 3, 1, &item(Some(1), 10))
}

// TEST_POINT: a forgotten version must leave no row in any table, not only be unreadable.
#[test]
fn forgetting_leaves_no_row_of_a_forgotten_version() -> Result<()> {
    let files = Scratch::new()?;
    let db = open(&files.0.join("database"))?;
    let head = history(&db)?;
    db.forget_before(head)?;
    db.0.verify(&[Item::NAME])
}

struct Recoded(Item);

impl Entity for Recoded {
    const NAME: &'static str = Item::NAME;
    fn codec_id() -> &'static str {
        Item::codec_id()
    }
    const INDEXES: &'static [Index<Self>] =
        &[Index::new("odd", |i| (i.0.code % 2).to_be_bytes().to_vec())];
    fn links(&self) -> Vec<crate::Link> {
        self.0.links()
    }
    fn encode(&self) -> Result<Vec<u8>> {
        self.0.encode()
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(Item::decode(bytes)?))
    }
}

// TEST_POINT: the half built tables of a rebuild hold keys of versions that are then forgotten.
#[test]
fn forget_between_rebuild_steps_leaves_no_forgotten_key() -> Result<()> {
    let files = Scratch::new()?;
    let path = files.0.join("database");
    let head = history(&open(&path)?)?;
    let rebuild = || Database::builder().collection::<Recoded>();
    assert!(!rebuild().migrate_indexes(&path, 3)?);
    open(&path)?.forget_before(head)?;
    while !rebuild().migrate_indexes(&path, 3)? {}
    let db = rebuild().open(&path)?;
    db.0.verify(&[Item::NAME])?;
    let view = db.peer(0)?.snapshot();
    let odd = view.lookup::<Recoded>("odd", 1u64.to_be_bytes(), None, 10)?;
    assert_eq!(odd, [Id::new(1)]);
    Ok(())
}

fn overtaken(published_first: bool) -> Result<()> {
    let files = Scratch::new()?;
    let db = open(&files.0.join("database"))?;
    let directory = files.0.join("published");
    history(&db)?;
    if published_first {
        db.publish(&directory)?;
        for code in 20..25 {
            db.collection::<Item>()?.create(0, &item(None, code))?;
        }
    }
    let disk = Disk::open(&directory)?;
    let mut publication = Publication::begin(&db.0, &disk)?;
    assert!(publication.step(Duration::ZERO)?);
    let beyond = db.collection::<Item>()?.create(0, &item(None, 30))?;
    let (head, _) = db
        .peer(0)?
        .snapshot()
        .collection::<Item>()?
        .get_versioned(beyond.raw())?
        .ok_or("missing item")?;
    db.forget_before(head)?;
    let error = publication.step(Duration::ZERO).err();
    assert_eq!(error.ok_or("kept publishing")?.to_string(), OVERTAKEN);
    Ok(())
}

// TEST_POINT: the floor passes the target of a first publication while it runs.
#[test]
fn first_publication_overtaken_by_a_forget_fails() -> Result<()> {
    overtaken(false)
}

// TEST_POINT: the floor passes the start of a later publication while it runs.
#[test]
fn later_publication_overtaken_by_a_forget_fails() -> Result<()> {
    overtaken(true)
}
