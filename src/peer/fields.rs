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
