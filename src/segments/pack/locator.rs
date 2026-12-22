//! Optional disk hash index for immutable publisher packs.
//!
//! The publisher lock serializes updates. Readers can race an append or observe
//! a torn pointer after a crash. Every hint is checked against the real pack
//! and the requested content hash, and a miss falls back to the original scan.
//! No correctness or durability guarantee relies on this file.
use super::{Disk, Hash, ROW};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

const FILE: &str = "packs.locator-v1";
const BUCKETS: usize = 1 << 16;
const HEAD_SIZE: usize = BUCKETS * 8;
const ENTRY: usize = 24;
const MAX_CHAIN: usize = 256;

fn bucket(key: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([key[0], key[1]])) * 8
}

fn pointer(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(bytes[..8].try_into().unwrap())
}

// One pack digest per append, followed by (key prefix, pack offset, prior
// offset) per block. Group writes for sorted keys sharing the same bucket.
pub(super) fn append(disk: &Disk, pack: Hash, bytes: &[u8]) -> io::Result<()> {
    let path = disk.root.join(FILE);
    let mut file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    if file.metadata()?.len() < HEAD_SIZE as u64 {
        file.set_len(HEAD_SIZE as u64)?;
    }
    let mut heads = vec![0; HEAD_SIZE];
    file.read_exact(&mut heads)?;
    let start = file.seek(SeekFrom::End(0))?;
    let count = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let mut records = Vec::with_capacity(32 + count * ENTRY);
    records.extend(pack);
    let mut touched = Vec::new();
    for row in bytes[4..4 + ROW * count].as_chunks::<ROW>().0 {
        let slot = bucket(row);
        if touched.last() != Some(&slot) {
            touched.push(slot);
        }
        let at = start + records.len() as u64;
        records.extend(&row[..8]);
        records.extend(start.to_be_bytes());
        records.extend(&heads[slot..slot + 8]);
        heads[slot..slot + 8].copy_from_slice(&at.to_be_bytes());
    }
    file.write_all(&records)?;
    if touched.len() > 256 {
        file.rewind()?;
        file.write_all(&heads)?;
    } else {
        for slot in touched {
            file.seek(SeekFrom::Start(slot as u64))?;
            file.write_all(&heads[slot..slot + 8])?;
        }
    }
    Ok(())
}

pub(super) fn reset(disk: &Disk) -> io::Result<()> {
    match std::fs::remove_file(disk.root.join(FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub(super) fn hint(disk: &Disk, key: Hash) -> io::Result<Option<Hash>> {
    let mut file = File::open(disk.root.join(FILE))?;
    file.seek(SeekFrom::Start(bucket(&key) as u64))?;
    let mut row = [0; ENTRY];
    file.read_exact(&mut row[..8])?;
    let mut at = pointer(&row);
    for _ in 0..MAX_CHAIN {
        if at < HEAD_SIZE as u64 {
            break;
        }
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut row)?;
        if row[..8] == key[..8] {
            let mut pack = [0; 32];
            file.seek(SeekFrom::Start(pointer(&row[8..])))?;
            file.read_exact(&mut pack)?;
            return Ok(Some(pack));
        }
        let previous = pointer(&row[16..]);
        if previous >= at {
            break;
        }
        at = previous;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Result,
        segments::{Blocks, pack::Batch},
    };
    use std::fs;
    #[test]
    fn resolves_all_packs_and_recovers_from_a_torn_index() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("locator-{}", getrandom::u64().unwrap()));
        fs::create_dir(&dir)?;
        let disk = Disk::open(&dir)?;
        let mut keys = Vec::new();
        for n in 0..8u32 {
            let mut batch = Batch::new(&disk);
            for i in 0..1024u32 {
                let body = (n * 1024 + i).to_be_bytes();
                keys.push((batch.body(&body)?, body));
            }
            batch.flush()?;
        }
        let reader = Disk::open(&dir)?;
        for (key, body) in keys.iter().step_by(83) {
            let pack = hint(&reader, *key)?.ok_or("missing locator")?;
            let path = reader.path(pack).with_extension("pack");
            assert_eq!(super::super::find(&path, *key)?.unwrap(), body);
            assert_eq!(reader.get(*key)?, body);
        }
        let (key, body) = keys[1];
        fs::write(dir.join(FILE), [0xff; HEAD_SIZE])?;
        assert_eq!(reader.get(key)?, body);
        fs::remove_file(dir.join(FILE))?;
        assert_eq!(reader.get(key)?, body);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
