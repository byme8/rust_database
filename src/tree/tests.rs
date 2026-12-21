use super::*;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct Memory {
    blocks: Mutex<HashMap<Hash, Vec<u8>>>,
    reads: AtomicUsize,
}

impl Blocks for Memory {
    fn get(&self, key: Hash) -> Result<Vec<u8>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.blocks
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| "missing page".into())
    }

    fn put(&self, data: &[u8]) -> Result<Hash> {
        let mut pages = self.blocks.lock().unwrap();
        let mut hash = [0; 32];
        hash[..8].copy_from_slice(&(pages.len() as u64).to_be_bytes());
        pages.insert(hash, data.to_vec());
        Ok(hash)
    }
}

#[test]
fn ordered_ranges_and_structural_sharing() -> Result<()> {
    let store = Memory::default();
    let mut root = None;
    for i in (0_u16..1024).rev() {
        root = set(&store, root, &i.to_be_bytes(), Some(&[9]))?;
    }
    let before = store.blocks.lock().unwrap().len();
    let key = 512_u16.to_be_bytes();
    let new = set(&store, root, &key, Some(&[4]))?;
    assert!(store.blocks.lock().unwrap().len() <= before + 4);
    assert_eq!(lookup(&store, root, &key)?, Some(vec![9]));
    assert_eq!(lookup(&store, new, &key)?, Some(vec![4]));
    store.reads.store(0, Ordering::Relaxed);
    let result = scan(&store, new, &[2], Some(&[2, 249]), 3)?;
    assert_eq!(
        result.iter().map(|r| r.0[1]).collect::<Vec<_>>(),
        [250, 251, 252]
    );
    assert!(store.reads.load(Ordering::Relaxed) <= 5);
    assert_eq!(scan(&store, new, &[1], Some(&[0]), 300)?.len(), 256);
    assert!(scan(&store, new, &[1], Some(&[2]), 3)?.is_empty());
    assert_eq!(scan(&store, new, &[], None, usize::MAX)?.len(), 1024);
    for i in 0_u16..1024 {
        root = set(&store, root, &i.to_be_bytes(), None)?;
    }
    assert_eq!(root, None);
    Ok(())
}

#[test]
fn truncated_or_extra_bytes_are_rejected() -> Result<()> {
    let store = Memory::default();
    let hash = set(&store, None, b"key", Some(b"value"))?.unwrap();
    let data = store.get(hash)?;
    for len in 0..data.len() {
        let bad = store.put(&data[..len])?;
        assert!(lookup(&store, Some(bad), b"key").is_err());
    }
    let bad = store.put(&[data, b"!".to_vec()].concat())?;
    assert!(lookup(&store, Some(bad), b"key").is_err());
    Ok(())
}
