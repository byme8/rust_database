use super::{Random, Scratch};
use crate::{Database, Entity, Id, Index, Link, Result, Snapshot};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

const LIVE: u64 = 9;
const CODES: u64 = 6;
const IDS: u64 = 90;
const GROUPS: u64 = 3;
const RANKS: u64 = 4;
const STEPS: u64 = 120;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Item {
    pub owner: Option<u64>,
    pub code: u64,
    pub rank: u64,
}

impl Entity for Item {
    const NAME: &'static str = "items";
    const INDEXES: &'static [Index<Self>] = &[
        Index::new("code", |i| i.code.to_be_bytes().to_vec()),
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

fn mutate(db: &Database, random: &mut Random) -> Result<()> {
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
    match chosen {
        Some(id) => {
            let (version, _) = current.get_versioned(id)?.ok_or("missing item")?;
            if random.next().is_multiple_of(4) {
                let _referenced = items.delete(Id::new(id), version);
            } else {
                items.update(id, version, group, &item)?;
            }
        }
        None => {
            items.create(group, &item)?;
        }
    }
    Ok(())
}

fn answers(view: &Snapshot) -> Result<String> {
    let mut all = String::new();
    for id in (1..=IDS).map(Id::<Item>::new) {
        let owned = view.related::<Item, _>("owner", id, None, 100)?;
        write!(all, "{id:?} {:?} {owned:?};", view.resolve(id)?)?;
    }
    for group in 0..GROUPS {
        let ids = view.collection::<Item>()?.ids(group, None, 100)?;
        write!(all, "group {group} {ids:?};")?;
    }
    for code in 0..CODES {
        let ids = view.lookup::<Item>("code", code.to_be_bytes(), None, 100)?;
        write!(all, "code {code} {ids:?};")?;
    }
    let ranks = view.range::<Item>("rank", 0, .., None, 100)?;
    write!(all, "ranks {ranks:?}")?;
    Ok(all)
}

// TEST_POINT: a forget at any revision leaves field, ordered and reference queries unchanged.
#[test]
fn forgetting_at_random_revisions_changes_no_answer_at_or_above_it() -> Result<()> {
    for seed in 0..6 {
        let files = Scratch::new()?;
        let db = Database::builder()
            .collection::<Item>()
            .open(files.0.join("database"))?;
        let mut random = Random(seed);
        let peer = db.peer(0)?;
        let mut expected = vec![answers(&peer.snapshot())?];
        for _ in 0..STEPS {
            mutate(&db, &mut random)?;
            let head = peer.sync()?;
            if head as usize == expected.len() {
                expected.push(answers(&peer.snapshot())?);
            }
            if random.next().is_multiple_of(8) {
                let floor = db.floor()?;
                db.forget_before(floor + random.next() % (head - floor + 1))?;
                db.0.verify(&[Item::NAME])?;
                let fresh = db.peer(0)?;
                for revision in db.floor()?..=head {
                    let actual = answers(&fresh.snapshot_at(revision)?)?;
                    assert_eq!(actual, expected[revision as usize], "seed {seed}");
                }
            }
        }
        assert!(db.floor()? > 0, "seed {seed} never forgot");
    }
    Ok(())
}
