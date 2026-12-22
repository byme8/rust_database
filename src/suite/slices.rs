use super::{Random, Scratch};
use crate::{
    Database, Entity, Id, Index, Link, PublishedSnapshot, Result,
    index_store::publication::Publication, segments::Disk,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

const LIVE: u64 = 9;
const CODES: u64 = 18;
const IDS: u64 = 80;
const GROUPS: u64 = 3;
const RANKS: u64 = 4;
const CACHE: usize = 16 << 20;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Item {
    owner: Option<u64>,
    code: u64,
    rank: u64,
}

impl Entity for Item {
    const NAME: &'static str = "items";
    const INDEXES: &'static [Index<Self>] = &[
        Index::unique("code", |i| i.code.to_be_bytes().to_vec()),
        Index::descending("rank", |i| (0, i.rank)),
    ];
    fn links(&self) -> Vec<Link> {
        let owner = self.owner.map(|id| Link::new("owner", Id::<Self>::new(id)));
        owner.into_iter().collect()
    }
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(bincode::serialize(self)?)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(bincode::deserialize(bytes)?)
    }
}

fn mutate(db: &Database, random: &mut Random) -> Result<bool> {
    let view = db.peer(0)?.snapshot();
    let current = view.collection::<Item>()?;
    let mut live = Vec::new();
    for group in 0..GROUPS {
        live.extend(current.ids(group, None, 100)?);
    }
    let mut pick = || live.get((random.next() % LIVE) as usize).copied();
    let (chosen, owner) = (pick(), pick());
    let item = Item {
        owner,
        code: random.next() % CODES,
        rank: random.next() % RANKS,
    };
    let items = db.collection::<Item>()?;
    let group = random.next() % GROUPS;
    let result = match chosen {
        Some(id) => {
            let (version, _) = current.get_versioned(id)?.ok_or("missing item")?;
            if random.next().is_multiple_of(5) {
                items.delete(Id::new(id), version).is_ok()
            } else {
                items.update(id, version, group, &item).is_ok()
            }
        }
        None => items.create(group, &item).is_ok(),
    };
    Ok(result)
}

fn compare(db: &Database, published: &PublishedSnapshot) -> Result<()> {
    let at = published.revision();
    let live = db.peer(0)?.snapshot_at(at)?;
    assert_eq!(published.commit_micros(), db.commit_micros(at)?);
    for id in (1..=IDS).map(Id::<Item>::new) {
        assert_eq!(published.resolve(id)?, live.resolve(id)?, "{id:?} at {at}");
        assert_eq!(
            published.related::<Item, _>("owner", id, None, 100)?,
            live.related::<Item, _>("owner", id, None, 100)?,
            "owned by {id:?} at {at}"
        );
    }
    for group in 0..GROUPS {
        assert_eq!(
            published.collection_ids(Item::NAME, group, None, 100)?,
            live.collection::<Item>()?.ids(group, None, 100)?,
            "group {group} at {at}"
        );
    }
    for code in 0..CODES {
        let key = code.to_be_bytes();
        assert_eq!(
            published.find_unique::<Item>("code", key)?,
            live.find_unique::<Item>("code", key)?,
            "code {code} at {at}"
        );
    }
    assert_eq!(
        published.range::<Item>("rank", 0, .., None, 100)?,
        live.range::<Item>("rank", 0, .., None, 100)?,
        "ranks at {at}"
    );
    Ok(())
}

fn publish_during_changes(db: &Database, path: &Path, random: &mut Random) -> Result<u64> {
    for _ in 0..25 {
        mutate(db, random)?;
    }
    let pinned = db.peer(0)?.snapshot().revision();
    let disk = Disk::open(path)?;
    let mut publication = Publication::begin(&db.0, &disk)?;
    let mut steps = 0;
    while publication.step(Duration::ZERO)? {
        mutate(db, random)?;
        steps += 1;
    }
    assert!(steps > 5);
    assert_eq!(publication.finish(random.next().is_multiple_of(2))?, pinned);
    Ok(pinned)
}

// TEST_POINT: records change, move and disappear between the reads of one publication.
#[test]
fn publication_stays_at_its_revision_while_records_change() -> Result<()> {
    std::thread::scope(|scope| {
        let runs: Vec<_> = (0..4).map(|seed| scope.spawn(move || run(seed))).collect();
        runs.into_iter().try_for_each(|run| run.join().unwrap())
    })
}

fn run(seed: u64) -> Result<()> {
    let files = Scratch::new()?;
    let path = files.0.join("published");
    let db = Database::builder()
        .collection::<Item>()
        .open(files.0.join("database"))?;
    let mut random = Random(seed);
    let first = publish_during_changes(&db, &path, &mut random)?;
    compare(&db, &PublishedSnapshot::open_local(&path, CACHE)?)?;
    publish_during_changes(&db, &path, &mut random)?;
    let last = publish_during_changes(&db, &path, &mut random)?;
    let view = PublishedSnapshot::open_local(&path, CACHE)?;
    for revision in first..=last {
        compare(&db, &view.snapshot_at(revision)?)?;
    }
    Ok(())
}
