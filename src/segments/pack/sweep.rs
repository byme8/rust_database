use super::{Batch, Disk, Hash, ROW, find, locator};
use crate::{
    Result,
    manifest::Manifest,
    segments::{Blocks, Step, allow, bounded},
    tree,
    walk::{Walker, archived},
};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

struct Pack {
    path: PathBuf,
    directory: Vec<u8>,
}

impl Pack {
    fn open(path: PathBuf) -> Result<Self> {
        let mut file = File::open(&path)?;
        let mut directory = vec![0; 4];
        file.read_exact(&mut directory)?;
        let count = u32::from_be_bytes(directory[..].try_into()?) as u64;
        let rows = count * ROW as u64;
        if rows + 4 > file.metadata()?.len() {
            return Err("truncated pack directory".into());
        }
        file.take(rows).read_to_end(&mut directory)?;
        Ok(Self { path, directory })
    }

    fn keys(&self) -> impl Iterator<Item = Hash> {
        self.directory[4..]
            .as_chunks::<ROW>()
            .0
            .iter()
            .map(|row| *row.first_chunk().unwrap())
    }

    fn digest(&self) -> Result<Hash> {
        let name = self.path.file_stem().and_then(|s| s.to_str());
        let name = name.ok_or("invalid pack name")?;
        let mut hash = Hash::default();
        for (i, byte) in hash.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&name[2 * i..2 * i + 2], 16)?;
        }
        Ok(hash)
    }
}

fn named_by_digest(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "pack")
        && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

struct Marking<'a> {
    source: &'a dyn Blocks,
    live: Mutex<HashSet<Hash>>,
}

impl Blocks for Marking<'_> {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        let bytes = self.source.get(key)?;
        self.live.lock().unwrap().insert(key);
        Ok(bytes)
    }
    fn put(&self, _: &[u8]) -> Result<Hash> {
        Err("read-only sweep".into())
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    pub removed_packs: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Disk {
    fn listed_packs(&self) -> Result<Vec<Pack>> {
        let mut packs = Vec::new();
        for entry in fs::read_dir(self.root.join("blocks"))? {
            let path = entry?.path();
            if named_by_digest(&path) {
                packs.push(Pack::open(path)?);
            }
        }
        Ok(packs)
    }

    fn pack_bytes(&self) -> Result<u64> {
        self.listed_packs()?
            .iter()
            .map(|p| Ok(fs::metadata(&p.path)?.len()))
            .sum()
    }

    fn live(&self, head: &Manifest) -> Result<HashSet<Hash>> {
        let marking = Marking {
            source: self,
            live: Mutex::default(),
        };
        Walker::new(&marking).read_every_block(head)?;
        Ok(marking.live.into_inner().unwrap())
    }

    fn remove(&self, packs: &[Pack]) -> Result<()> {
        if packs.is_empty() {
            return Ok(());
        }
        for pack in packs {
            fs::remove_file(&pack.path)?;
        }
        let blocks = self.root.join("blocks");
        if allow(Step::SyncDir, &blocks.join("any"))? {
            #[cfg(unix)]
            File::open(&blocks)?.sync_all()?;
        }
        locator::reset(self)?;
        for pack in self.listed_packs()? {
            locator::append(self, pack.digest()?, &pack.directory)?;
        }
        Ok(())
    }

    pub(crate) fn sweep(&self, head: &Manifest) -> Result<usize> {
        let live = self.live(head)?;
        let mut dead = self.listed_packs()?;
        dead.retain(|pack| !pack.keys().any(|key| live.contains(&key)));
        self.remove(&dead)?;
        Ok(dead.len())
    }

    fn pruned(&self, head: &Manifest, oldest: u64, batch: &mut Batch<'_>) -> Result<Manifest> {
        let mut next = head.clone();
        next.history = None;
        archived(self, head, |mut old| {
            if old.revision >= oldest {
                old.history = next.history;
                old.archive(batch)?;
                next.history = old.history;
                batch.retain_roots([next.history, None, None])?;
                if batch.full() {
                    batch.flush()?;
                }
            }
            Ok(())
        })?;
        Ok(next)
    }

    pub(crate) fn compact(&self, head: &Manifest, oldest: u64) -> Result<Compaction> {
        let bytes_before = self.pack_bytes()?;
        let mut batch = Batch::new(self);
        let first = tree::scan(self, head.history, b"", None, 1)?;
        let prunes = first
            .first()
            .is_some_and(|(revision, _)| revision.as_slice() < &oldest.to_be_bytes()[..]);
        let next = if prunes {
            self.pruned(head, oldest, &mut batch)?
        } else {
            head.clone()
        };
        batch.flush()?;

        let live = self.live(&next)?;
        let mut stale = self.listed_packs()?;
        stale.retain(|pack| pack.keys().any(|key| !live.contains(&key)));
        let mut moved = HashSet::new();
        for pack in &stale {
            for key in pack.keys() {
                if live.contains(&key) && moved.insert(key) {
                    batch.body(&find(&pack.path, key)?.ok_or("missing packed block")?)?;
                }
                if batch.full() {
                    batch.flush()?;
                }
            }
        }
        batch.flush()?;
        self.publish(&bincode::serialize(&next)?)?;

        let rewritten: HashSet<_> = stale.iter().map(|pack| pack.path.clone()).collect();
        let mut obsolete = self.listed_packs()?;
        obsolete.retain(|pack| {
            rewritten.contains(&pack.path) && pack.keys().any(|key| !live.contains(&key))
        });
        self.remove(&obsolete)?;
        Ok(Compaction {
            removed_packs: obsolete.len(),
            bytes_before,
            bytes_after: self.pack_bytes()?,
        })
    }

    pub(crate) fn published(path: &Path) -> Result<Self> {
        bounded(&path.join("HEAD"), crate::segments::MAX_BYTES + 32)?;
        Self::open(path)
    }
}
