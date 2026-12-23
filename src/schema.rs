use crate::{Entity, Result};
use std::collections::BTreeMap;

pub(crate) type Schema = BTreeMap<String, String>;

pub(crate) const FINGERPRINT_LENGTH: usize = 16;

pub(crate) fn declared<T: Entity>() -> Result<String> {
    let codec = T::codec_id();
    if codec.trim().is_empty() || codec.contains('\0') {
        return Err("invalid codec ID".into());
    }
    let mut indexes = BTreeMap::new();
    for index in T::INDEXES {
        let form = index.stored_form();
        if index.name.trim().is_empty()
            || form.contains('\0')
            || indexes.insert(index.name, form).is_some()
        {
            return Err("invalid or duplicate index name".into());
        }
    }
    let mut references: Vec<_> = T::REFERENCES
        .iter()
        .map(|(field, target)| reference_form(field, target))
        .collect();
    references.sort();
    let parts = std::iter::once(codec.to_owned())
        .chain(indexes.into_values())
        .chain(references);
    Ok(parts.collect::<Vec<_>>().join("\0"))
}

pub(crate) fn reference_form(field: &str, target: &str) -> String {
    format!("R{field}={target}")
}

fn references(stored: &str) -> impl Iterator<Item = &str> {
    stored
        .split('\0')
        .skip(1)
        .filter(|part| part.starts_with('R'))
}

pub(crate) fn links_may_differ(old: &Schema, new: &Schema) -> bool {
    old.iter().any(|(name, old)| {
        let new = new.get(name).map_or("", String::as_str);
        let has_references = references(new).next().is_some();
        !references(old).eq(references(new)) || has_references && codec(old) != codec(new)
    })
}

pub(crate) fn has_index(stored: &str, form: &str) -> bool {
    stored.split('\0').skip(1).any(|index| index == form)
}

pub(crate) fn codec(stored: &str) -> (&str, Option<&str>) {
    let id = stored.split('\0').next().unwrap_or_default();
    match id.rsplit_once('#') {
        Some((base, fingerprint))
            if id.starts_with("derived:") && fingerprint.len() == FINGERPRINT_LENGTH =>
        {
            (base, Some(fingerprint))
        }
        _ => (id, None),
    }
}

fn same_layout(stored: &str, declared: &str) -> bool {
    match (codec(stored).1, codec(declared).1) {
        (Some(stored), Some(declared)) => stored == declared,
        _ => true,
    }
}

pub(crate) fn reject_unversioned_change(old: &Schema, new: &Schema) -> Result<()> {
    for (name, old) in old {
        let Some(new) = new.get(name) else { continue };
        if codec(old).0 == codec(new).0 && !same_layout(old, new) {
            return Err(format!(
                "{name}: fields changed without a new version: raise version and add upgrade"
            )
            .into());
        }
    }
    Ok(())
}

pub(crate) struct Readable {
    pub name: &'static str,
    pub declared: String,
    pub previous: &'static [&'static str],
}

impl Readable {
    pub fn of<T: Entity>() -> Result<Self> {
        Ok(Self {
            name: T::NAME,
            declared: declared::<T>()?,
            previous: T::PREVIOUS_CODECS,
        })
    }

    pub fn reads(&self, stored: &str) -> bool {
        let (old, new) = (codec(stored).0, codec(&self.declared).0);
        if old == new {
            same_layout(stored, &self.declared)
        } else {
            self.previous.contains(&old)
        }
    }
}
