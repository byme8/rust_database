use crate::{Entity, Id, Result};
use std::collections::BTreeMap;

/// A single exact-match byte key per record. Include normalization in the extractor.
pub struct Index<T> {
    name: &'static str,
    unique: bool,
    extract: fn(&T) -> Vec<u8>,
}
impl<T> Index<T> {
    pub const fn new(name: &'static str, extract: fn(&T) -> Vec<u8>) -> Self {
        Self {
            name,
            unique: false,
            extract,
        }
    }
    pub const fn unique(name: &'static str, extract: fn(&T) -> Vec<u8>) -> Self {
        Self {
            name,
            unique: true,
            extract,
        }
    }
}

// Keep the original stored codec ID for collections without indexes.
pub(crate) fn schema<T: Entity>() -> Result<String> {
    let mut codec = T::codec_id().to_owned();
    if codec.trim().is_empty() || codec.contains('\0') {
        return Err("invalid codec ID".into());
    }
    let mut names = BTreeMap::new();
    for index in T::INDEXES {
        if index.name.trim().is_empty()
            || index.name.contains('\0')
            || names.insert(index.name, index.unique).is_some()
        {
            return Err("invalid or duplicate index name".into());
        }
    }
    for (name, unique) in names {
        codec.push('\0');
        codec.push(if unique { 'U' } else { 'I' });
        codec.push_str(name);
    }
    Ok(codec)
}

pub(crate) fn prefix<T: Entity>(name: &str, value: &[u8]) -> Result<Vec<u8>> {
    if !T::INDEXES.iter().any(|i| i.name == name) {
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
        .map(|i| Ok((prefix::<T>(i.name, &(i.extract)(value))?, i.unique)))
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
