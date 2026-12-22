//! Publisher-only packs. The wire and cache still address individual verified blocks.
mod locator;
mod sweep;
use super::{Blocks, Disk, Hash, MAX_BYTES, check, digest, replace};
use crate::{Result, tree};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Mutex,
};
pub use sweep::Compaction;
const ROW: usize = 40;
const LIMIT: usize = 8 << 20;

fn find(path: &Path, key: Hash) -> Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    let mut count = [0; 4];
    file.read_exact(&mut count)?;
    let mut hi = u32::from_be_bytes(count) as u64;
    let mut lo = 0;
    while lo < hi {
        let mid = (lo + hi) / 2;
        file.seek(SeekFrom::Start(4 + mid * ROW as u64))?;
        let mut row = [0; ROW];
        file.read_exact(&mut row)?;
        match row[..32].cmp(&key) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let at = u32::from_be_bytes(row[32..36].try_into()?);
                let len = u32::from_be_bytes(row[36..].try_into()?) as usize;
                if len > MAX_BYTES {
                    return Err("invalid packed block length".into());
                }
                file.seek(SeekFrom::Start(at.into()))?;
                let mut data = vec![0; len];
                file.read_exact(&mut data)?;
                check(&data, key)?;
                return Ok(Some(data));
            }
        }
    }
    Ok(None)
}

impl Disk {
    pub(super) fn packed(&self, key: Hash) -> Result<Vec<u8>> {
        if let Ok(Some(pack)) = locator::hint(self, key)
            && let Ok(Some(data)) = find(&self.path(pack).with_extension("pack"), key)
        {
            return Ok(data);
        }
        for entry in fs::read_dir(self.root.join("blocks"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|x| x == "pack")
                && let Some(data) = find(&path, key)?
            {
                return Ok(data);
            }
        }
        Err("missing segment".into())
    }
}

#[derive(Default)]
struct Pending {
    blocks: BTreeMap<Hash, Vec<u8>>,
    bytes: usize,
}
pub(crate) struct Batch<'a> {
    disk: &'a Disk,
    pending: Mutex<Pending>,
    retained: HashSet<Hash>,
    bodies: HashSet<Hash>,
}
impl<'a> Batch<'a> {
    pub fn new(disk: &'a Disk) -> Self {
        Self {
            disk,
            pending: Mutex::default(),
            retained: HashSet::new(),
            bodies: HashSet::new(),
        }
    }
    pub fn body(&mut self, data: &[u8]) -> Result<Hash> {
        let hash = self.put(data)?;
        self.bodies.insert(hash);
        Ok(hash)
    }
    pub fn retain_roots(&mut self, roots: [Option<Hash>; 3]) -> Result<()> {
        let mut work: Vec<_> = roots.into_iter().flatten().collect();
        while let Some(hash) = work.pop() {
            if self.pending.get_mut().unwrap().blocks.contains_key(&hash)
                && self.retained.insert(hash)
            {
                work.extend(tree::children(self, hash)?);
            }
        }
        Ok(())
    }
    pub fn full(&self) -> bool {
        self.pending.lock().unwrap().bytes >= LIMIT
    }
    pub fn flush(&mut self) -> Result<()> {
        let pending = std::mem::take(self.pending.get_mut().unwrap());
        let mut blocks = pending.blocks;
        blocks.retain(|k, _| self.retained.contains(k) || self.bodies.contains(k));
        self.bodies.clear();
        self.retained.clear();
        if blocks.is_empty() {
            return Ok(());
        }
        let mut bytes = vec![0; 4 + ROW * blocks.len()];
        bytes[..4].copy_from_slice(&u32::try_from(blocks.len())?.to_be_bytes());
        for (i, (hash, data)) in blocks.into_iter().enumerate() {
            let start = u32::try_from(bytes.len())?;
            let at = 4 + i * ROW;
            bytes[at..at + 32].copy_from_slice(&hash);
            bytes[at + 32..at + 36].copy_from_slice(&start.to_be_bytes());
            bytes[at + 36..at + 40].copy_from_slice(&u32::try_from(data.len())?.to_be_bytes());
            bytes.extend(data);
        }
        let hash = digest(&bytes);
        let path = self.disk.path(hash).with_extension("pack");
        replace(&path, &bytes)?;
        // Hints are disposable. A locator write failure leaves the pack readable.
        let _ = locator::append(self.disk, hash, &bytes);
        Ok(())
    }
}

impl Blocks for Batch<'_> {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        if let Some(bytes) = self.pending.lock().unwrap().blocks.get(&key) {
            return Ok(bytes.clone());
        }
        self.disk.get(key)
    }
    fn put(&self, bytes: &[u8]) -> Result<Hash> {
        if bytes.len() > MAX_BYTES {
            return Err("oversized block".into());
        }
        let key = digest(bytes);
        let mut pending = self.pending.lock().unwrap();
        if pending.blocks.insert(key, bytes.to_vec()).is_none() {
            pending.bytes += bytes.len() + ROW;
        }
        Ok(key)
    }
}
