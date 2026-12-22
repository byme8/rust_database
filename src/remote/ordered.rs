use crate::{Entity, Id, RemoteSnapshot, Result, field::Window};
impl RemoteSnapshot {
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
        self.manifest.require_index::<T>(index)?;
        let Some(w) = Window::new(index, partition, bounds, after)? else {
            return Ok(vec![]);
        };
        self.merge_keys(&w.prefix, Some(w.start.clone()), Some(&w.end), limit)?
            .iter()
            .map(|k| w.decode(k))
            .collect()
    }
}
