use crate::{
    Entity, Result,
    schema::{Readable, has_index, reference_form},
    segments::{Blocks, Hash},
    tree,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Manifest {
    pub schema: std::collections::BTreeMap<String, String>,
    pub format: u32,
    pub commit_micros: Option<u64>,
    pub identity: u128,
    pub revision: u64,
    pub indexed: u64,
    pub base: Option<Hash>,
    pub recent: Option<Hash>,
    pub history: Option<Hash>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Entry {
    pub group: u64,
    pub version: u64,
    pub body: Hash,
    pub links: Vec<(String, String, u64)>,
}

pub(crate) fn key(prefix: &[u8], id: u64) -> Vec<u8> {
    [prefix, &id.to_be_bytes()].concat()
}

pub(crate) fn primary(name: &str, id: u64) -> Result<Vec<u8>> {
    Ok(key(&bincode::serialize(&(0u8, name))?, id))
}

pub(crate) fn group(name: &str, id: u64) -> Result<Vec<u8>> {
    Ok(bincode::serialize(&(1u8, name, id))?)
}

pub(crate) fn relation(source: &str, field: &str, target: &str, id: u64) -> Result<Vec<u8>> {
    Ok(bincode::serialize(&(2u8, source, field, target, id))?)
}

impl Entry {
    pub fn memberships(&self, name: &str, id: u64) -> Result<Vec<Vec<u8>>> {
        let mut keys = vec![key(&group(name, self.group)?, id)];
        for (field, target, to) in &self.links {
            keys.push(key(&relation(name, field, target, *to)?, id));
        }
        Ok(keys)
    }
}

pub(crate) fn optional_head(result: Result<Vec<u8>>) -> Result<Option<Manifest>> {
    match result {
        Ok(bytes) => Ok(Some(Manifest::decode(&bytes)?)),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

impl Manifest {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        use bincode::Options;
        let parsed: Self = bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .with_limit(bytes.len() as u64)
            .reject_trailing_bytes()
            .deserialize(bytes)?;
        if parsed.format != 2 || parsed.indexed > parsed.revision {
            return Err("invalid manifest".into());
        }
        Ok(parsed)
    }

    pub fn entry(&self, blocks: &dyn Blocks, name: &str, id: u64) -> Result<Option<Entry>> {
        let k = primary(name, id)?;
        let data = match tree::lookup(blocks, self.recent, &k)? {
            Some(value) => Some(value),
            None => tree::lookup(blocks, self.base, &k)?,
        };
        data.filter(|v| !v.is_empty())
            .map(|v| Ok(bincode::deserialize(&v)?))
            .transpose()
    }

    pub fn change(&mut self, blocks: &dyn Blocks, name: &str, id: u64, entry: Entry) -> Result<()> {
        let new = entry.memberships(name, id)?;
        let previous = self
            .entry(blocks, name, id)?
            .map(|e| e.memberships(name, id))
            .transpose()?
            .unwrap_or_default();
        // Empty values mask an old membership until the next checkpoint.
        for k in previous.iter().filter(|k| !new.contains(k)) {
            self.recent = tree::set(blocks, self.recent, k, Some(&[]))?;
        }
        for k in new.iter().filter(|k| !previous.contains(k)) {
            self.recent = tree::set(blocks, self.recent, k, Some(&[1]))?;
        }
        self.recent = tree::set(
            blocks,
            self.recent,
            &primary(name, id)?,
            Some(&bincode::serialize(&entry)?),
        )?;
        Ok(())
    }

    pub fn delete(&mut self, blocks: &dyn Blocks, name: &str, id: u64) -> Result<()> {
        let old = self
            .entry(blocks, name, id)?
            .ok_or("missing published delete target")?;
        for key in old
            .memberships(name, id)?
            .into_iter()
            .chain([primary(name, id)?])
        {
            self.recent = tree::set(blocks, self.recent, &key, Some(&[]))?;
        }
        Ok(())
    }
    pub fn archive(&mut self, disk: &dyn Blocks) -> Result<()> {
        let bytes = bincode::serialize(self)?;
        self.history = tree::set(
            disk,
            self.history,
            &self.revision.to_be_bytes(),
            Some(&bytes),
        )?;
        Ok(())
    }

    pub fn fold(&mut self, blocks: &dyn Blocks) -> Result<()> {
        if self.base.is_none() && self.indexed == 0 && self.history.is_none() {
            self.base = self.recent;
        } else {
            let mut cursor = None;
            loop {
                let batch = tree::scan(blocks, self.recent, b"", cursor.as_deref(), 64)?;
                if batch.is_empty() {
                    break;
                }
                for (k, v) in batch {
                    self.base = tree::set(
                        blocks,
                        self.base,
                        &k,
                        (!v.is_empty()).then_some(v.as_slice()),
                    )?;
                    cursor = Some(k);
                }
            }
        }
        self.recent = None;
        self.indexed = self.revision;
        Ok(())
    }
}

impl Manifest {
    pub fn precedes(&self, next: &Self) -> Result<()> {
        if next.identity != self.identity || next.revision < self.revision {
            return Err("foreign or older database manifest".into());
        }
        Ok(())
    }

    pub fn supersedes(&self, current: &Self) -> bool {
        self.revision != current.revision
            || self.indexed > current.indexed
            || self.schema != current.schema
    }

    pub fn readable_by(&self, types: &[Readable]) -> bool {
        types.iter().all(|entry| {
            let stored = self.schema.get(entry.name);
            stored.is_none_or(|stored| entry.reads(stored))
        })
    }

    pub fn require_name(&self, name: &str) -> Result<&str> {
        match self.schema.get(name) {
            Some(stored) => Ok(stored),
            None if name.is_empty() => Ok(""),
            None => Err("unknown collection".into()),
        }
    }

    pub fn require<T: Entity>(&self) -> Result<()> {
        let stored = self.schema.get(T::NAME).ok_or("unknown collection")?;
        if !Readable::of::<T>()?.reads(stored) {
            return Err(format!("incompatible codec for {}", T::NAME).into());
        }
        Ok(())
    }

    pub fn require_reference<T: Entity>(&self, name: &str) -> Result<()> {
        self.require::<T>()?;
        for (field, target) in T::REFERENCES {
            if *field == name && !has_index(&self.schema[T::NAME], &reference_form(field, target)) {
                return Err(format!("reference {name} is not in this publication").into());
            }
        }
        Ok(())
    }

    pub fn require_index<T: Entity>(&self, name: &str) -> Result<()> {
        self.require::<T>()?;
        let Some(index) = T::INDEXES.iter().find(|index| index.name == name) else {
            return Err("unknown index".into());
        };
        if !has_index(&self.schema[T::NAME], &index.stored_form()) {
            return Err(format!("index {name} is not in this publication").into());
        }
        Ok(())
    }
}
