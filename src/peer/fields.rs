use super::{Key, Snapshot};
use crate::{Entity, Id, Result};
use std::sync::Arc;

impl Snapshot {
    /// Exact match, ascending IDs and an exclusive cursor. Reads no bodies.
    pub fn lookup<T: Entity>(
        &self,
        index: &str,
        value: impl AsRef<[u8]>,
        after: Option<Id<T>>,
        limit: usize,
    ) -> Result<Vec<Id<T>>> {
        self.collection::<T>()?;
        let prefix: Arc<[u8]> = crate::field::prefix::<T>(index, value.as_ref())?.into();
        Ok(self
            .pages(after.map(Id::raw), limit, |cursor| {
                Key::Field(T::NAME, prefix.clone(), self.revision, cursor)
            })?
            .into_iter()
            .map(Id::new)
            .collect())
    }
}

impl Snapshot {
    pub fn range<T: Entity>(
        &self,
        index: &str,
        partition: u64,
        bounds: impl std::ops::RangeBounds<u64>,
        after: Option<(u64, Id<T>)>,
        limit: usize,
    ) -> Result<Vec<(u64, Id<T>)>> {
        self.partition_range(index, &partition.to_le_bytes(), bounds, after, limit)
    }

    pub(crate) fn partition_range<T: Entity>(
        &self,
        index: &str,
        partition: &[u8],
        bounds: impl std::ops::RangeBounds<u64>,
        after: Option<(u64, Id<T>)>,
        limit: usize,
    ) -> Result<Vec<(u64, Id<T>)>> {
        self.collection::<T>()?;
        let Some(mut w) = crate::field::Window::new(index, partition, bounds, after)? else {
            return Ok(vec![]);
        };
        let mut rows = Vec::new();
        while rows.len() < limit {
            let key = Key::Ordered(Arc::new((w.start.clone(), w.end.clone())), self.revision);
            let super::Value::Ordered(page) =
                self.peer.0.lock().unwrap().read(key, self.revision)?
            else {
                unreachable!()
            };
            for k in page.iter().take(limit - rows.len()) {
                rows.push(w.decode(k)?);
            }
            if page.len() < super::PAGE_SIZE {
                break;
            }
            w.start = page.last().unwrap().clone();
        }
        Ok(rows)
    }
}
