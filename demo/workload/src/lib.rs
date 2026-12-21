use rust_database::{Database, Entity, Peer, Result, Snapshot};
use serde::{Deserialize, Serialize};
use std::path::Path;
mod generate;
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

fn database(path: &Path) -> Result<Database> {
    Database::builder()
        .cache_bytes(16 * MIB)
        .collection::<Stats>()
        .collection::<Transcript>()
        .collection::<Summary>()
        .open(path)
}

pub struct Inbox {
    pub stats: Stats,
    pub peer: Peer,
    view: Snapshot,
}
pub struct Page {
    pub rows: Vec<Summary>,
    pub next: Option<u64>,
}
impl Inbox {
    pub fn open(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err("generate the workload first".into());
        }
        let peer = database(path)?.peer(16 * MIB)?;
        let view = peer.snapshot();
        let stats = view
            .collection::<Stats>()?
            .get(1)?
            .ok_or("incomplete fixture")?;
        Ok(Self { stats, peer, view })
    }
    pub fn list(&self, include_settled: bool, after: Option<u64>) -> Result<Page> {
        let index = self.view.collection::<Summary>()?;
        let mut keys = index.ids(0, after, PAGE + 1)?;
        if include_settled {
            keys.extend(index.ids(1, after, PAGE + 1)?);
            keys.sort_unstable();
        }
        let next = (keys.len() > PAGE).then(|| keys[PAGE - 1]);
        let rows = keys
            .into_iter()
            .take(PAGE)
            .map(|key| index.get(key)?.ok_or_else(|| "missing summary".into()))
            .collect::<Result<_>>()?;
        Ok(Page { rows, next })
    }
    pub fn read(&self, row: &Summary, page: usize) -> Result<Vec<Post>> {
        if page >= row.count.div_ceil(CHUNK) {
            return Err("invalid transcript page".into());
        }
        Ok(self
            .view
            .collection::<Transcript>()?
            .get(row.thread * 256 + page as u64)?
            .ok_or("missing transcript")?
            .0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
