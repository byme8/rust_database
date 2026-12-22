use super::{IndexStore, fields::EDGES};
use crate::{Result, manifest};
use std::ops::Bound::{Excluded, Included};

impl IndexStore {
    pub(crate) fn ordered_page(
        &self,
        start: &[u8],
        end: &[u8],
        at: u64,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let tx = self.read_at(at)?;
        let edges = tx.open_table(EDGES)?;
        let split = |key: &[u8]| -> Result<u64> {
            Ok(u64::from_be_bytes(key[key.len() - 8..].try_into()?))
        };
        let upper = Included((&end[..end.len() - 8], split(end)?, u64::MAX));
        let mut cursor = start.to_vec();
        let mut ids = Vec::new();
        while ids.len() < limit && cursor.as_slice() < end {
            let lower = if cursor.len() == end.len() {
                Excluded((&cursor[..cursor.len() - 8], split(&cursor)?, u64::MAX))
            } else {
                Included((cursor.as_slice(), 0, 0))
            };
            let Some((key, _)) = edges.range((lower, upper))?.next().transpose()? else {
                break;
            };
            let (prefix, id, _) = key.value();
            cursor = manifest::key(prefix, id);
            if edges
                .range((prefix, id, 0)..=(prefix, id, at))?
                .next_back()
                .transpose()?
                .is_some_and(|(_, v)| v.value())
            {
                ids.push(cursor.clone());
            }
        }
        Ok(ids)
    }
}
