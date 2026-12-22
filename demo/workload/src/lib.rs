use live::Reply;
use rust_database::{Builder, Database, Entity, Peer, Result, Snapshot, Transaction};
use serde::{Deserialize, Serialize};
use std::path::Path;
mod generate;
mod live;
pub use generate::seed;

pub const PAGE: usize = 20;
pub const CHUNK: usize = 6;
pub const MIB: usize = 1024 * 1024;
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Summary {
    pub thread: u64,
    pub title: String,
    pub settled: bool,
    pub latest: u64,
    pub count: usize,
    pub preview: String,
    pub author: String,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Post {
    pub author: String,
    pub text: String,
    pub time: u64,
    pub trace: String,
}
#[derive(Serialize, Deserialize)]
struct Transcript(Vec<Post>);
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Stats {
    pub threads: u64,
    pub active: u64,
    pub messages: u64,
    pub bytes: u64,
    pub now: u64,
}
macro_rules! model {
    ($t:ty,$name:literal) => {
        impl Entity for $t {
            const NAME: &'static str = $name;
            fn encode(&self) -> Result<Vec<u8>> {
                Ok(bincode::serialize(self)?)
            }
            fn decode(bytes: &[u8]) -> Result<Self> {
                Ok(bincode::deserialize(bytes)?)
            }
        }
    };
}
model!(Summary, "inbox_activity_v1");
model!(Transcript, "transcript_pages_v1");
model!(Stats, "workload_v1");

pub type Cursor = (u64, u64);
struct Activity(Summary);
impl Entity for Activity {
    const NAME: &'static str = "inbox_activity_v2";
    const INDEXES: &'static [rust_database::Index<Self>] = &[
        rust_database::Index::descending("status_latest", |r| (u64::from(r.0.settled), r.0.latest)),
        rust_database::Index::descending("latest", |r| (0, r.0.latest)),
    ];
    fn encode(&self) -> Result<Vec<u8>> {
        self.0.encode()
    }
    fn decode(b: &[u8]) -> Result<Self> {
        Ok(Self(Summary::decode(b)?))
    }
}
fn builder() -> Builder {
    Database::builder()
        .cache_bytes(16 * MIB)
        .collection::<Stats>()
        .collection::<Transcript>()
        .collection::<Summary>()
        .collection::<Activity>()
        .collection::<Reply>()
        .migration("import-first-generation", import_first_generation)
}

fn live(path: &Path) -> Result<Database> {
    builder().open_or_migrate(path, |step| eprintln!("{step:?}"))
}

fn import_first_generation(before: &Snapshot, tx: &mut Transaction<'_>) -> Result<()> {
    if !before
        .range::<Activity>("latest", 0, .., None, 1)?
        .is_empty()
    {
        return Ok(());
    }
    let old = before.collection::<Summary>()?;
    let mut activity = tx.collection::<Activity>()?;
    for group in [0, 1] {
        for id in old.ids(group, None, usize::MAX)? {
            let row = old.get(id)?.ok_or("missing summary")?;
            activity.insert(row.thread, 0, &Activity(row))?;
        }
    }
    Ok(())
}

pub struct Inbox {
    pub stats: Stats,
    pub peer: Peer,
    db: Database,
    view: Snapshot,
}
pub struct Page {
    pub rows: Vec<Summary>,
    pub next: Option<Cursor>,
}
impl Inbox {
    pub fn open(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err("generate the workload first".into());
        }
        let db = live(path)?;
        let peer = db.peer(16 * MIB)?;
        let view = peer.snapshot();
        let stats = view
            .collection::<Stats>()?
            .get(1)?
            .ok_or("incomplete fixture")?;
        Ok(Self {
            stats,
            peer,
            db,
            view,
        })
    }
    pub fn list(&self, include_settled: bool, after: Option<Cursor>) -> Result<Page> {
        let name = if include_settled {
            "latest"
        } else {
            "status_latest"
        };
        let keys = self.view.range::<Activity>(
            name,
            0,
            ..,
            after.map(|(v, id)| (v, rust_database::Id::new(id))),
            PAGE + 1,
        )?;
        let next = (keys.len() > PAGE).then(|| {
            let (v, id) = keys[PAGE - 1];
            (v, id.raw())
        });
        let rows = keys
            .into_iter()
            .take(PAGE)
            .map(|(_, id)| Ok(self.view.resolve(id)?.ok_or("missing summary")?.0))
            .collect::<Result<_>>()?;
        Ok(Page { rows, next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_first_generation(source: &Inbox, path: &Path) -> Result<()> {
        let db = Database::builder()
            .collection::<Stats>()
            .collection::<Transcript>()
            .collection::<Summary>()
            .open(path)?;
        let transcripts = source.view.collection::<Transcript>()?;
        db.transaction(|tx| {
            for thread in 1..=source.stats.threads {
                let row = source
                    .view
                    .resolve(rust_database::Id::<Activity>::new(thread))?
                    .ok_or("missing summary")?
                    .0;
                let newest_first = ((u64::from(u32::MAX) - row.latest) << 32) | thread;
                let group = u64::from(row.settled);
                tx.collection::<Summary>()?
                    .insert(newest_first, group, &row)?;
                for id in transcripts.ids(thread, None, usize::MAX)? {
                    let chunk = transcripts.get(id)?.ok_or("missing transcript")?;
                    tx.collection::<Transcript>()?.insert(id, thread, &chunk)?;
                }
            }
            tx.collection::<Stats>()?.insert(1, 0, &source.stats)
        })?;
        Ok(())
    }

    #[test]
    fn a_first_generation_file_is_upgraded_with_the_same_threads() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("inbox-upgrade-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        seed(&dir.join("new"), 90)?;
        let new = Inbox::open(&dir.join("new"))?;
        write_first_generation(&new, &dir.join("old"))?;
        for _ in 0..2 {
            let upgraded = Inbox::open(&dir.join("old"))?;
            for include in [false, true] {
                let mut cursor = None;
                loop {
                    let expected = new.list(include, cursor)?;
                    let actual = upgraded.list(include, cursor)?;
                    assert_eq!(format!("{:?}", actual.rows), format!("{:?}", expected.rows));
                    assert_eq!(actual.next, expected.next);
                    for row in &actual.rows {
                        let posts = upgraded.read(row, 0)?;
                        assert_eq!(format!("{posts:?}"), format!("{:?}", new.read(row, 0)?));
                    }
                    cursor = actual.next;
                    if cursor.is_none() {
                        break;
                    }
                }
            }
        }
        drop(new);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn filters_and_cursors_match_the_full_fixture() -> Result<()> {
        let path = std::env::temp_dir().join(format!("inbox-{}.redb", std::process::id()));
        seed(&path, 701)?;
        let db = Inbox::open(&path)?;
        for include in [false, true] {
            let mut expected: Vec<_> = (0..701u64)
                .filter(|i| include || i * 37 % 100 < 3)
                .collect();
            expected.sort_by_key(|i| (i * 104729 % 701 / 2, *i));
            let mut seen = vec![];
            let mut cursor = None;
            loop {
                let page = db.list(include, cursor)?;
                assert!(page.rows.len() <= PAGE);
                for r in page.rows {
                    assert!(include || !r.settled);
                    seen.push(r.thread - 1);
                }
                cursor = page.next;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(expected, seen);
        }
        let row = &db.list(false, None)?.rows[0];
        let mut posts = vec![];
        for i in 0..row.count.div_ceil(CHUNK) {
            posts.extend(db.read(row, i)?);
        }
        assert_eq!(posts.len(), row.count);
        assert_eq!(posts[0].time, row.latest);
        assert!(posts.windows(2).all(|w| w[0].time > w[1].time));
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }
}
