mod boundaries;
mod concurrency;
mod corruption;
pub(crate) mod disk;
mod failures;
mod forgetting;
mod forgotten;
mod model;
mod operations;
mod publication;
mod published;
mod random;
mod slices;
mod storage;
mod wire;

use crate::{Database, Entity, Id, Link, Result, index_store::IndexStore};
use serde::{Deserialize, Serialize};
use std::{any::TypeId, collections::HashMap, io, path::PathBuf, sync::Arc};
use storage::Storage;

const NAMES: [&str; 3] = ["", Node::NAME, Tag::NAME];
const RAW: usize = 0;
const NODE: usize = 1;
const TAG: usize = 2;

#[derive(Debug, Serialize, Deserialize)]
struct Node {
    parent: Option<u64>,
    tag: Option<u64>,
    text: Vec<u8>,
}

impl Entity for Node {
    const NAME: &'static str = "nodes";
    fn links(&self) -> Vec<Link> {
        let parent = self
            .parent
            .map(|id| Link::new("parent", Id::<Node>::new(id)));
        let tag = self.tag.map(|id| Link::new("tag", Id::<Tag>::new(id)));
        parent.into_iter().chain(tag).collect()
    }
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(bincode::serialize(self)?)
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(bincode::deserialize(bytes)?)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Tag(Vec<u8>);

impl Entity for Tag {
    const NAME: &'static str = "tags";
    fn encode(&self) -> Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        Ok(Self(bytes.to_vec()))
    }
}

fn open(storage: &Storage) -> Result<Database> {
    let registry = HashMap::from([
        (Node::NAME, TypeId::of::<Node>()),
        (Tag::NAME, TypeId::of::<Tag>()),
    ]);
    let db = redb::Database::builder()
        .set_cache_size(1024 * 1024)
        .create_with_backend(storage.clone())?;
    let store = IndexStore::prepare_schema(
        db,
        [
            (Node::NAME.to_owned(), Node::codec_id().to_owned()),
            (Tag::NAME.to_owned(), Tag::codec_id().to_owned()),
        ]
        .into(),
    )?;
    Ok(Database(Arc::new(store), Arc::new(registry)))
}

#[derive(Debug, Default)]
struct Faults {
    count: u64,
    at: Option<u64>,
    sticky: bool,
    hit: bool,
}

impl Faults {
    fn at(at: u64, sticky: bool) -> Self {
        Self {
            at: Some(at),
            sticky,
            ..Self::default()
        }
    }

    fn check(&mut self) -> io::Result<()> {
        self.count += 1;
        let fails = self
            .at
            .is_some_and(|n| self.count == n || self.sticky && self.count > n);
        if fails {
            self.hit = true;
            return Err(io::Error::other("simulated disk failure"));
        }
        Ok(())
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let nonce = getrandom::u64().map_err(|_| "no randomness")?;
        let path = std::env::temp_dir().join(format!("rust-db-suite-{nonce:016x}"));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn copy(&self, from: &str, to: &str) -> Result<PathBuf> {
        let (from, to) = (self.0.join(from), self.0.join(to));
        std::fs::create_dir_all(to.join("blocks"))?;
        for part in ["", "blocks"] {
            for entry in std::fs::read_dir(from.join(part))? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    std::fs::copy(entry.path(), to.join(part).join(entry.file_name()))?;
                }
            }
        }
        Ok(to)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
