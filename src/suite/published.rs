use super::NAMES;
use crate::{
    Database, Result,
    manifest::{self, Entry, Manifest},
    segments::{Blocks, Disk, Hash},
    tree,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
};

struct Tracked {
    disk: Disk,
    seen: Mutex<BTreeSet<Hash>>,
}

impl Blocks for Tracked {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        self.seen.lock().unwrap().insert(key);
        self.disk.get(key)
    }
    fn put(&self, _: &[u8]) -> Result<Hash> {
        Err("read-only".into())
    }
}

fn normalized(mut entry: Entry) -> Entry {
    entry.links.sort();
    entry
}

fn verify_manifest(db: &Database, blocks: &Tracked, head: &Manifest) -> Result<usize> {
    let at = head.revision;
    assert_eq!(
        head.recent.is_none(),
        head.indexed == at,
        "index state {at}"
    );
    let rows = |root| tree::scan(blocks, root, b"", None, usize::MAX);
    let mut actual: BTreeMap<_, _> = rows(head.base)?.into_iter().collect();
    let tombstones = actual.values().filter(|v| v.is_empty()).count();
    actual.extend(rows(head.recent)?);
    actual.retain(|_, value| !value.is_empty());

    for ((name, id), record) in db.0.records_at(&NAMES, at)? {
        let primary = manifest::primary(&name, id)?;
        let value = actual
            .remove(&primary)
            .ok_or_else(|| format!("{name}/{id} missing at {at}"))?;
        let entry = normalized(bincode::deserialize(&value)?);
        assert_eq!(
            (entry.group, entry.version),
            (record.group, record.version),
            "{name}/{id} at {at}"
        );
        assert_eq!(entry.links, record.links, "{name}/{id} links at {at}");
        assert_eq!(
            blocks.get(entry.body)?,
            record.body,
            "{name}/{id} body at {at}"
        );
        for key in entry.memberships(&name, id)? {
            assert_eq!(actual.remove(&key), Some(vec![1]), "{name}/{id} at {at}");
        }
    }
    assert!(actual.is_empty(), "stray index entries at {at}");
    Ok(tombstones)
}

pub(super) struct Report {
    pub revision: u64,
    pub reachable: usize,
    pub stored: usize,
    pub base_tombstones: usize,
}

pub(super) fn verify(db: &Database, path: &Path) -> Result<Report> {
    let blocks = Tracked {
        disk: Disk::open(path)?,
        seen: Mutex::default(),
    };
    let head = Manifest::decode(&blocks.disk.head()?)?;
    let base_tombstones = verify_manifest(db, &blocks, &head)?;
    let history = tree::scan(&blocks, head.history, b"", None, usize::MAX)?;
    for (i, (key, value)) in history.iter().enumerate() {
        let old = Manifest::decode(value)?;
        let expected = head.revision - (history.len() - i) as u64;
        assert_eq!(old.revision, expected, "archive is not contiguous");
        assert_eq!(key.as_slice(), old.revision.to_be_bytes());
        assert_eq!(old.identity, head.identity);
        if old.revision >= db.floor()? {
            verify_manifest(db, &blocks, &old)?;
        }
    }
    let reachable = blocks.seen.lock().unwrap().len();
    use std::io::Read;
    let mut stored = 0;
    for file in std::fs::read_dir(path.join("blocks"))? {
        let file = file?.path();
        if file.extension().is_some_and(|ext| ext == "pack") {
            let mut count = [0; 4];
            std::fs::File::open(file)?.read_exact(&mut count)?;
            stored += u32::from_be_bytes(count) as usize;
        } else {
            stored += 1;
        }
    }
    Ok(Report {
        revision: head.revision,
        reachable,
        base_tombstones,
        stored,
    })
}
