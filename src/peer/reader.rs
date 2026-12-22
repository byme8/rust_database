use super::Snapshot;
use crate::{
    Entity, Id, Reader, Result,
    query::{Position, Source, by_id, by_order},
};

impl Reader for Snapshot {
    fn revision(&self) -> u64 {
        self.revision()
    }

    fn versioned<T: Entity>(&self, id: Id<T>) -> Result<Option<(u64, T)>> {
        self.collection::<T>()?.get_versioned(id.raw())
    }

    fn candidates<T: Entity>(
        &self,
        source: &Source,
        after: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Position>> {
        self.collection::<T>()?;
        let last = after.map(|(_, id)| id);
        Ok(match source {
            Source::Group(group) => by_id(self.read_ids(T::NAME, *group, last, limit)?),
            Source::Related(link) => by_id(self.read_related(T::NAME, *link, last, limit)?),
            Source::Equal(index, key) => by_id(
                self.lookup::<T>(index, key, last.map(Id::new), limit)?
                    .into_iter()
                    .map(Id::raw),
            ),
            Source::Range(index, partition, from, to) => by_order(self.partition_range::<T>(
                index,
                partition,
                (*from, *to),
                after.map(|(at, id)| (at, Id::new(id))),
                limit,
            )?),
        })
    }
}
