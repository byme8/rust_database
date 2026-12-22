use crate::{
    Database, Record, Result, Snapshot,
    index_store::{Batch, IndexStore, Mutation},
};
use std::{any::TypeId, collections::HashMap, marker::PhantomData, path::Path, sync::Arc};

/// NAME is the durable namespace. Keep it stable across builds and peers.
pub trait Entity: Sized + 'static {
    const NAME: &'static str;
    const INDEXES: &'static [crate::Index<Self>] = &[];
    /// Override for a stable codec identifier across Rust type renames.
    fn codec_id() -> &'static str {
        std::any::type_name::<Self>()
    }
    fn links(&self) -> Vec<crate::Link> {
        Vec::new()
    }
    fn encode(&self) -> Result<Vec<u8>>;
    fn decode(bytes: &[u8]) -> Result<Self>;
}

pub(crate) type Registry = Arc<HashMap<&'static str, TypeId>>;

fn registered<T: Entity>(registry: &Registry) -> Result<()> {
    if registry.get(T::NAME) != Some(&TypeId::of::<T>()) {
        return Err("unregistered entity type".into());
    }
    Ok(())
}

pub struct Builder {
    types: Vec<(&'static str, TypeId, Result<String>)>,
    cache: usize,
}

impl Builder {
    pub fn collection<T: Entity>(mut self) -> Self {
        self.types
            .push((T::NAME, TypeId::of::<T>(), crate::field::schema::<T>()));
        self
    }
    pub fn cache_bytes(mut self, bytes: usize) -> Self {
        self.cache = bytes;
        self
    }
    pub fn open(self, path: impl AsRef<Path>) -> Result<Database> {
        let mut registry = HashMap::new();
        let mut schema = std::collections::BTreeMap::new();
        for (name, ty, codec) in self.types {
            schema.insert(name.to_owned(), codec?);
            if name.trim().is_empty() || registry.insert(name, ty).is_some() {
                return Err("empty codec or invalid collection name".into());
            }
        }
        let store = IndexStore::open(path, self.cache, schema)?;
        Ok(Database(Arc::new(store), Arc::new(registry)))
    }
}

impl Database {
    pub fn builder() -> Builder {
        Builder {
            types: vec![],
            cache: 32 * 1024 * 1024,
        }
    }
    pub fn collection<T: Entity>(&self) -> Result<Collection<'_, T>> {
        registered::<T>(&self.1)?;
        Ok(Collection(self, PhantomData))
    }
    pub(crate) fn write(
        &self,
        name: &'static str,
        id: u64,
        group: u64,
        expected: Option<u64>,
        body: &[u8],
    ) -> Result<u64> {
        if body.len() > crate::MAX_RECORD {
            return Err("record too large".into());
        }
        self.0.commit(&[Mutation {
            delete: false,
            name,
            id,
            group,
            expected,
            body: body.to_vec(),
            links: vec![],
            fields: vec![],
        }])
    }
    /// Stage typed mutations, then validate versions and publish one revision.
    pub fn transaction(
        &self,
        build: impl FnOnce(&mut Transaction<'_>) -> Result<()>,
    ) -> Result<u64> {
        self.transaction_with(build).map(|(revision, ())| revision)
    }

    /// Return the revision and closure result only after a successful commit.
    /// The first staged create holds the writer until the closure finishes.
    pub fn transaction_with<R>(
        &self,
        build: impl FnOnce(&mut Transaction<'_>) -> Result<R>,
    ) -> Result<(u64, R)> {
        let mut tx = Transaction {
            registry: &self.1,
            batch: Batch::new(self.0.clone()),
        };
        let result = build(&mut tx)?;
        self.validate(&tx.batch.writes)?;
        Ok((tx.batch.commit()?, result))
    }

    fn validate(&self, writes: &[Mutation]) -> Result<()> {
        for write in writes {
            for link in &write.links {
                if link.field.trim().is_empty() || !self.1.contains_key(link.target) {
                    return Err("empty field or unregistered reference target".into());
                }
            }
        }
        Ok(())
    }
}

pub struct Transaction<'a> {
    registry: &'a Registry,
    batch: Batch,
}

impl Transaction<'_> {
    pub fn collection<T: Entity>(&mut self) -> Result<Pending<'_, T>> {
        registered::<T>(self.registry)?;
        Ok(Pending(&mut self.batch, PhantomData))
    }
}

pub struct Pending<'a, T>(&'a mut Batch, PhantomData<T>);
impl<T: Entity> Pending<'_, T> {
    /// The returned ID can be referenced by subsequent writes in this batch.
    pub fn create(&mut self, group: u64, value: &T) -> Result<crate::Id<T>> {
        self.0
            .create(Mutation {
                delete: false,
                name: T::NAME,
                id: 0,
                group,
                expected: None,
                body: value.encode()?,
                links: value.links(),
                fields: crate::field::keys(value)?,
            })
            .map(crate::Id::new)
    }
    pub fn delete(&mut self, id: crate::Id<T>, expected: u64) -> Result<()> {
        self.0.push(Mutation::deletion(T::NAME, id.raw(), expected));
        Ok(())
    }
    pub fn insert(&mut self, id: u64, group: u64, value: &T) -> Result<()> {
        self.stage(id, group, None, value)
    }
    pub fn update(&mut self, id: u64, expected: u64, group: u64, value: &T) -> Result<()> {
        self.stage(id, group, Some(expected), value)
    }
    fn stage(&mut self, id: u64, group: u64, expected: Option<u64>, value: &T) -> Result<()> {
        self.0.push(Mutation {
            delete: false,
            name: T::NAME,
            id,
            group,
            expected,
            body: value.encode()?,
            links: value.links(),
            fields: crate::field::keys(value)?,
        });
        Ok(())
    }
}

pub struct Collection<'a, T>(&'a Database, PhantomData<T>);
impl<T: Entity> Collection<'_, T> {
    pub fn delete(&self, id: crate::Id<T>, expected: u64) -> Result<u64> {
        self.0
            .transaction(|tx| tx.collection::<T>()?.delete(id, expected))
    }
    /// Allocate an ID in this collection and commit the value atomically.
    pub fn create(&self, group: u64, value: &T) -> Result<crate::Id<T>> {
        self.0
            .transaction_with(|tx| tx.collection::<T>()?.create(group, value))
            .map(|(_, id)| id)
    }

    /// Explicit-key insert for imports or restoring existing identities.
    pub fn insert(&self, id: u64, group: u64, value: &T) -> Result<u64> {
        self.0
            .transaction(|tx| tx.collection::<T>()?.insert(id, group, value))
    }
    pub fn update(&self, id: u64, expected: u64, group: u64, value: &T) -> Result<u64> {
        self.0
            .transaction(|tx| tx.collection::<T>()?.update(id, expected, group, value))
    }
    pub fn get(&self, id: u64) -> Result<Option<T>> {
        self.0.peer(0)?.snapshot().collection::<T>()?.get(id)
    }
}

impl Snapshot {
    pub fn collection<T: Entity>(&self) -> Result<ReadCollection<'_, T>> {
        registered::<T>(&self.peer.1)?;
        Ok(ReadCollection(self, PhantomData))
    }
    pub fn collection_by_name(&self, name: &str) -> Result<RawCollection<'_>> {
        let (&key, _) = self
            .peer
            .1
            .get_key_value(name)
            .ok_or("unknown collection")?;
        Ok(RawCollection(self, key))
    }
}

pub struct RawCollection<'a>(&'a Snapshot, &'static str);
impl RawCollection<'_> {
    pub fn get_raw(&self, id: u64) -> Result<Option<Record>> {
        self.0.read_record(self.1, id)
    }
    pub fn ids(&self, group: u64, after: Option<u64>, limit: usize) -> Result<Vec<u64>> {
        self.0.read_ids(self.1, group, after, limit)
    }
}

pub struct ReadCollection<'a, T>(&'a Snapshot, PhantomData<T>);
impl<T: Entity> ReadCollection<'_, T> {
    pub fn get(&self, id: u64) -> Result<Option<T>> {
        self.get_versioned(id).map(|r| r.map(|(_, value)| value))
    }
    pub fn get_versioned(&self, id: u64) -> Result<Option<(u64, T)>> {
        self.0
            .read_record(T::NAME, id)?
            .map(|r| Ok((r.version, T::decode(&r.body)?)))
            .transpose()
    }
    pub fn ids(&self, group: u64, after: Option<u64>, limit: usize) -> Result<Vec<u64>> {
        self.0.read_ids(T::NAME, group, after, limit)
    }
}
