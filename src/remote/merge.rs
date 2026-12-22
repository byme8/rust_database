use super::{RemoteSnapshot, Result, manifest, tree};
use std::collections::BTreeMap;
impl RemoteSnapshot {
    pub(super) fn merge(
        &self,
        prefix: &[u8],
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        self.merge_keys(
            prefix,
            after.map(|id| manifest::key(prefix, id)),
            None,
            limit,
        )?
        .into_iter()
        .map(|k| Ok(u64::from_be_bytes(k[prefix.len()..].try_into()?)))
        .collect()
    }
    pub(super) fn merge_keys(
        &self,
        prefix: &[u8],
        mut cursor: Option<Vec<u8>>,
        upper: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let mut ids = Vec::new();

        while ids.len() < limit {
            let count = (limit - ids.len()).min(64);
            let scan = |root| tree::scan(&*self.client, root, prefix, cursor.as_deref(), count);
            let base = scan(self.manifest.base)?;
            let tail = scan(self.manifest.recent)?;
            // Only emit the interval fully covered by both sorted scans.
            let end = [&base, &tail]
                .into_iter()
                .filter(|rows| rows.len() == count)
                .map(|rows| rows.last().unwrap().0.clone())
                .min();
            let mut merged = BTreeMap::new();
            for (key, value) in base.into_iter().chain(tail) {
                if end.as_ref().is_none_or(|e| key <= *e) {
                    merged.insert(key, !value.is_empty());
                }
            }
            for (key, active) in merged {
                if upper.is_some_and(|max| key.as_slice() > max) {
                    return Ok(ids);
                }
                if active {
                    ids.push(key);
                    if ids.len() == limit {
                        break;
                    }
                }
            }
            if end.is_none() {
                break;
            }
            cursor = end;
        }
        Ok(ids)
    }
}
