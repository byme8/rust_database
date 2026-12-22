use crate::{Entity, Result, Snapshot};
use std::{
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
};

/// A stable numeric ID scoped to one entity type.
pub struct Id<T>(u64, PhantomData<fn() -> T>);

impl<T> Id<T> {
    pub const fn new(raw: u64) -> Self {
        Self(raw, PhantomData)
    }
    pub const fn raw(self) -> u64 {
        self.0
    }
}
impl<T> Copy for Id<T> {}
impl<T> Clone for Id<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> PartialEq for Id<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T> Eq for Id<T> {}
impl<T> Hash for Id<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state)
    }
}
impl<T> fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Id").field(&self.0).finish()
    }
}

/// A named, single-valued reference emitted by Entity::links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Link {
    pub(crate) field: &'static str,
    pub(crate) target: &'static str,
    pub(crate) id: u64,
}
impl Link {
    pub fn new<T: Entity>(field: &'static str, target: Id<T>) -> Self {
        Self {
            field,
            target: T::NAME,
            id: target.raw(),
        }
    }
}

impl Snapshot {
    pub fn resolve<T: Entity>(&self, id: Id<T>) -> Result<Option<T>> {
        self.collection::<T>()?.get(id.raw())
    }

    /// Reverse traversal in source ID order, without loading source bodies.
    pub fn related<S: Entity, T: Entity>(
        &self,
        field: &'static str,
        target: Id<T>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Id<S>>> {
        self.collection::<S>()?;
        self.collection::<T>()?;
        let ids = self.read_related(S::NAME, Link::new(field, target), after, limit)?;
        Ok(ids.into_iter().map(Id::new).collect())
    }
}
