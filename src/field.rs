use crate::{Entity, Id, Result, index::Extract};

pub(crate) fn prefix<T: Entity>(name: &str, value: &[u8]) -> Result<Vec<u8>> {
    if !T::INDEXES
        .iter()
        .any(|i| i.name == name && matches!(i.extract, Extract::Bytes(_)))
    {
        return Err("unknown index".into());
    }
    let bytes = bincode::serialize(&(3u8, T::NAME, name, value))?;
    if bytes.len() > 8192 {
        return Err("index key exceeds 8192 bytes".into());
    }
    Ok(bytes)
}

pub(crate) type Keys = Vec<(Vec<u8>, bool)>;
pub(crate) fn keys<T: Entity>(value: &T) -> Result<Keys> {
    T::INDEXES
        .iter()
        .map(|i| {
            let key = match i.extract {
                Extract::Bytes(f) => prefix::<T>(i.name, &f(value))?,
                Extract::Ordered(desc, f) => {
                    let (part, v) = f(value);
                    ordered_key::<T>(i.name, &part.to_le_bytes(), desc, v)?
                }
                Extract::Partitioned(desc, f) => {
                    let (part, v) = f(value);
                    ordered_key::<T>(i.name, &part, desc, v)?
                }
            };
            Ok((key, i.unique))
        })
        .collect()
}

fn find<T: Entity>(
    index: &str,
    lookup: impl FnOnce() -> Result<Vec<Id<T>>>,
    resolve: impl FnOnce(Id<T>) -> Result<Option<T>>,
) -> Result<Option<(Id<T>, T)>> {
    if !T::INDEXES.iter().any(|i| i.name == index && i.unique) {
        return Err("expected a declared unique index".into());
    }
    match lookup()?.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some((
            *id,
            resolve(*id)?.ok_or("dangling unique index entry")?,
        ))),
        _ => Err("multiple records for a unique key".into()),
    }
}

impl crate::Snapshot {
    /// Resolve a unique key and its record at this revision.
    pub fn find_unique<T: Entity>(
        &self,
        index: &str,
        value: impl AsRef<[u8]>,
    ) -> Result<Option<(Id<T>, T)>> {
        find(
            index,
            || self.lookup(index, value, None, 2),
            |id| self.resolve(id),
        )
    }
}
impl crate::RemoteSnapshot {
    /// Resolve a unique key and its record at this revision.
    pub fn find_unique<T: Entity>(
        &self,
        index: &str,
        value: impl AsRef<[u8]>,
    ) -> Result<Option<(Id<T>, T)>> {
        find(
            index,
            || self.lookup(index, value, None, 2),
            |id| self.resolve(id),
        )
    }
}

fn ordered_key<T: Entity>(name: &str, part: &[u8], desc: bool, at: u64) -> Result<Vec<u8>> {
    let mut key = ordered_prefix::<T>(name, part)?;
    key.extend(if desc { !at } else { at }.to_be_bytes());
    Ok(key)
}

fn ordered_prefix<T: Entity>(name: &str, part: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = bincode::serialize(&(4u8, T::NAME, name))?;
    bytes.extend(part);
    if bytes.len() > 8184 {
        return Err("ordered index prefix too long".into());
    }
    Ok(bytes)
}
fn descending<T: Entity>(name: &str) -> Result<bool> {
    match T::INDEXES
        .iter()
        .find(|i| i.name == name)
        .map(|i| &i.extract)
    {
        Some(Extract::Ordered(desc, _) | Extract::Partitioned(desc, _)) => Ok(*desc),
        _ => Err("expected ordered index".into()),
    }
}

pub(crate) struct Window {
    pub prefix: Vec<u8>,
    pub start: Vec<u8>,
    pub end: Vec<u8>,
    desc: bool,
}
impl Window {
    pub fn new<T: Entity>(
        name: &str,
        partition: &[u8],
        bounds: impl std::ops::RangeBounds<u64>,
        after: Option<(u64, Id<T>)>,
    ) -> Result<Option<Self>> {
        use std::ops::Bound::*;
        let desc = descending::<T>(name)?;
        let prefix = ordered_prefix::<T>(name, partition)?;
        let min = match bounds.start_bound() {
            Included(v) => Some(*v),
            Excluded(v) => v.checked_add(1),
            Unbounded => Some(0),
        };
        let max = match bounds.end_bound() {
            Included(v) => Some(*v),
            Excluded(v) => v.checked_sub(1),
            Unbounded => Some(u64::MAX),
        };
        let (Some(a), Some(b)) = (min, max) else {
            return Ok(None);
        };
        if a > b {
            return Ok(None);
        }
        let (lo, hi) = if desc { (!b, !a) } else { (a, b) };
        let mut start = crate::manifest::key(&prefix, lo);
        let end = crate::manifest::key(&crate::manifest::key(&prefix, hi), u64::MAX);
        if let Some((v, id)) = after {
            let k = crate::manifest::key(&prefix, if desc { !v } else { v });
            start = start.max(crate::manifest::key(&k, id.raw()));
        }
        Ok((start < end).then_some(Self {
            prefix,
            start,
            end,
            desc,
        }))
    }
    pub fn decode<T>(&self, k: &[u8]) -> Result<(u64, Id<T>)> {
        let data = k
            .strip_prefix(self.prefix.as_slice())
            .ok_or("invalid ordered prefix")?;
        if data.len() != 16 {
            return Err("invalid ordered key".into());
        }
        let v = u64::from_be_bytes(data[..8].try_into()?);
        Ok((
            if self.desc { !v } else { v },
            Id::new(u64::from_be_bytes(data[8..].try_into()?)),
        ))
    }
}
