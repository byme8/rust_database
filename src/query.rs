use crate::{
    Entity, Id, Link, Result,
    key::{OrderKey, index_key},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ops::{Bound, RangeBounds};

const SCAN_BUDGET: usize = 4096;
const BATCH: usize = 64;

pub(crate) type Position = (u64, u64);
type Predicate<T> = Box<dyn Fn(&T) -> bool + Send + Sync>;

mod sealed {
    pub trait Sealed {}
    impl Sealed for crate::Snapshot {}
    impl Sealed for crate::RemoteSnapshot {}
}

pub trait Reader: Clone + sealed::Sealed {
    fn revision(&self) -> u64;
    fn versioned<T: Entity>(&self, id: Id<T>) -> Result<Option<(u64, T)>>;
    fn candidates<T: Entity>(
        &self,
        source: &Source,
        after: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Position>>;

    fn fetch<T: Entity>(&self, id: Id<T>) -> Result<Option<T>> {
        Ok(self.versioned(id)?.map(|(_, value)| value))
    }
}

#[derive(Clone, Serialize)]
pub enum Source {
    #[doc(hidden)]
    Group(u64),
    #[doc(hidden)]
    Equal(&'static str, Vec<u8>),
    #[doc(hidden)]
    Range(&'static str, Vec<u8>, Bound<u64>, Bound<u64>),
    #[doc(hidden)]
    Related(Link),
}

pub(crate) fn by_id(ids: impl IntoIterator<Item = u64>) -> Vec<Position> {
    ids.into_iter().map(|id| (0, id)).collect()
}

pub(crate) fn by_order<T>(rows: Vec<(u64, Id<T>)>) -> Vec<Position> {
    rows.into_iter().map(|(at, id)| (at, id.raw())).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    query: u64,
    revision: u64,
    position: Position,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row<T> {
    pub id: Id<T>,
    pub version: u64,
    pub value: T,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<R> {
    pub rows: Vec<R>,
    pub next: Option<Cursor>,
}

pub struct Query<T> {
    source: Source,
    filter: Option<Predicate<T>>,
    scan_budget: usize,
}

impl<T: Entity> Query<T> {
    fn from(source: Source) -> Self {
        Self {
            source,
            filter: None,
            scan_budget: SCAN_BUDGET,
        }
    }
    pub fn group(group: u64) -> Self {
        Self::from(Source::Group(group))
    }
    pub fn related<R: Entity>(field: &'static str, target: Id<R>) -> Self {
        Self::from(Source::Related(Link::new(field, target)))
    }
    pub fn equal(index: &'static str, value: impl Serialize) -> Self {
        Self::from(Source::Equal(index, index_key(&value)))
    }
    pub fn matching_bytes(index: &'static str, key: impl Into<Vec<u8>>) -> Self {
        Self::from(Source::Equal(index, key.into()))
    }
    pub fn range<K: OrderKey>(
        index: &'static str,
        partition: impl Serialize,
        bounds: impl RangeBounds<K>,
    ) -> Self {
        Self::from(Source::Range(
            index,
            index_key(&partition),
            bounds.start_bound().map(OrderKey::order_key),
            bounds.end_bound().map(OrderKey::order_key),
        ))
    }

    pub fn filter(mut self, keep: impl Fn(&T) -> bool + Send + Sync + 'static) -> Self {
        self.filter = Some(match self.filter {
            Some(first) => Box::new(move |value| first(value) && keep(value)),
            None => Box::new(keep),
        });
        self
    }
    pub fn scan_budget(mut self, candidates: usize) -> Self {
        self.scan_budget = candidates.max(1);
        self
    }

    fn fingerprint(&self) -> Result<u64> {
        let bytes = bincode::serialize(&(T::NAME, &self.source))?;
        let digest = Sha256::digest(bytes);
        Ok(u64::from_be_bytes(digest[..8].try_into()?))
    }

    fn start(&self, view: &impl Reader, after: Option<Cursor>) -> Result<Option<Position>> {
        after
            .map(|cursor| {
                if cursor.revision != view.revision() || cursor.query != self.fingerprint()? {
                    return Err("cursor belongs to another query or snapshot".into());
                }
                Ok(cursor.position)
            })
            .transpose()
    }

    fn cursor(&self, view: &impl Reader, position: Position) -> Result<Cursor> {
        Ok(Cursor {
            query: self.fingerprint()?,
            revision: view.revision(),
            position,
        })
    }

    pub fn ids(
        &self,
        view: &impl Reader,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Page<Id<T>>> {
        if self.filter.is_some() {
            return Err("a filtered query must read records".into());
        }
        let start = self.start(view, after)?;
        let mut found = view.candidates::<T>(&self.source, start, limit.saturating_add(1))?;
        let more = found.len() > limit;
        found.truncate(limit);
        Ok(Page {
            next: match found.last() {
                Some(last) if more => Some(self.cursor(view, *last)?),
                _ => None,
            },
            rows: found.into_iter().map(|(_, id)| Id::new(id)).collect(),
        })
    }

    pub fn page(
        &self,
        view: &impl Reader,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Page<Row<T>>> {
        let mut position = self.start(view, after)?;
        let mut rows = Vec::new();
        let mut scanned = 0;
        loop {
            let batch = view.candidates::<T>(&self.source, position, BATCH)?;
            let exhausted = batch.len() < BATCH;
            for candidate in batch {
                if rows.len() == limit || scanned == self.scan_budget {
                    let next = position.map(|p| self.cursor(view, p)).transpose()?;
                    return Ok(Page { rows, next });
                }
                let id = Id::new(candidate.1);
                let (version, value) = view.versioned(id)?.ok_or("dangling index entry")?;
                if self.filter.as_ref().is_none_or(|keep| keep(&value)) {
                    rows.push(Row { id, version, value });
                }
                position = Some(candidate);
                scanned += 1;
            }
            if exhausted {
                return Ok(Page { rows, next: None });
            }
        }
    }
}
