use super::RemoteSnapshot;
use crate::{
    Entity, Id, Reader, Result,
    manifest::relation,
    query::{Position, Source, by_id, by_order},
};

impl Reader for RemoteSnapshot {
    fn revision(&self) -> u64 {
        self.revision()
    }

    fn versioned<T: Entity>(&self, id: Id<T>) -> Result<Option<(u64, T)>> {
        self.manifest.require::<T>()?;
        self.get_raw(T::NAME, id.raw())?
            .map(|record| Ok((record.version, T::decode(&record.body)?)))
            .transpose()
    }

    fn candidates<T: Entity>(
        &self,
        source: &Source,
        after: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Position>> {
        self.manifest.require::<T>()?;
        let last = after.map(|(_, id)| id);
        Ok(match source {
            Source::Group(group) => by_id(self.collection_ids(T::NAME, *group, last, limit)?),
            Source::Related(link) => {
                self.manifest.require_reference::<T>(link.field)?;
                let prefix = relation(T::NAME, link.field, link.target, link.id)?;
                by_id(self.merge(&prefix, last, limit)?)
            }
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
