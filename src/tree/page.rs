use super::{Blocks, Hash, Result};

pub(super) const FANOUT: usize = 32;
const TAG: &[u8] = b"RDBT\x01";

pub(super) type Entry = (Vec<u8>, Vec<u8>);

pub(super) struct Page {
    pub height: u8,
    pub entries: Vec<Entry>,
}

impl Page {
    pub fn route(&self, key: &[u8]) -> usize {
        self.entries
            .partition_point(|row| row.0.as_slice() <= key)
            .saturating_sub(1)
    }

    pub fn hash_at(&self, i: usize) -> Result<Hash> {
        Ok(self.entries[i].1.as_slice().try_into()?)
    }

    pub fn child(&self, store: &dyn Blocks, i: usize) -> Result<Self> {
        let child = Self::load(store, self.hash_at(i)?)?;
        if child.height + 1 != self.height || child.entries[0].0 != self.entries[i].0 {
            return Err("invalid tree child".into());
        }
        Ok(child)
    }

    pub fn load(store: &dyn Blocks, hash: Hash) -> Result<Self> {
        let data = store.get(hash)?;
        let mut input = data.strip_prefix(TAG).ok_or("invalid tree page")?;
        let [height, count]: [u8; 2] = input
            .split_off(..2)
            .ok_or("missing page header")?
            .try_into()?;
        if height > 64 || count == 0 || usize::from(count) > FANOUT {
            return Err("invalid tree dimensions".into());
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(count.into());
        for _ in 0..count {
            let key = field(&mut input)?;
            let value = field(&mut input)?;
            if entries.last().is_some_and(|row| row.0 >= key) || (height > 0 && value.len() != 32) {
                return Err("invalid tree entry".into());
            }
            entries.push((key, value));
        }
        if !input.is_empty() {
            return Err("trailing page bytes".into());
        }
        Ok(Page { height, entries })
    }

    pub fn persist(self, store: &dyn Blocks) -> Result<Vec<Entry>> {
        if self.height > 64 {
            return Err("tree height exceeded".into());
        }
        let len = self.entries.len();
        if len == 0 {
            return Ok(vec![]);
        }
        let width = if len > FANOUT { len.div_ceil(2) } else { len };
        self.entries
            .chunks(width)
            .map(|chunk| {
                let mut bytes = TAG.to_vec();
                bytes.extend([self.height, u8::try_from(chunk.len())?]);
                for (key, value) in chunk {
                    for item in [key, value] {
                        bytes.extend(u32::try_from(item.len())?.to_be_bytes());
                        bytes.extend_from_slice(item);
                    }
                }
                Ok((chunk[0].0.clone(), store.put(&bytes)?.to_vec()))
            })
            .collect()
    }
}

fn field(input: &mut &[u8]) -> Result<Vec<u8>> {
    let size = input.split_off(..4).ok_or("missing field size")?;
    let len = usize::try_from(u32::from_be_bytes(size.try_into()?))?;
    Ok(input
        .split_off(..len)
        .ok_or("truncated tree field")?
        .to_vec())
}
