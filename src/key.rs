use crate::{Entity, Id, Link, Result};
use bincode::Options;
use serde::{Serialize, de::DeserializeOwned};

pub fn index_key(value: &impl Serialize) -> Vec<u8> {
    bincode::serialize(value).expect("index keys use plain serializable values")
}

pub trait OrderKey {
    fn order_key(&self) -> u64;
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl OrderKey for $t {
            fn order_key(&self) -> u64 {
                u64::from(*self)
            }
        }
    )*};
}
macro_rules! signed {
    ($($t:ty),*) => {$(
        impl OrderKey for $t {
            fn order_key(&self) -> u64 {
                (i64::from(*self) as u64) ^ (1 << 63)
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64, bool);
signed!(i8, i16, i32, i64);

impl<T> OrderKey for Id<T> {
    fn order_key(&self) -> u64 {
        self.raw()
    }
}

pub trait Reference {
    const TARGET: &'static str;
    fn link(&self, field: &'static str) -> Option<Link>;
}

impl<T: Entity> Reference for Id<T> {
    const TARGET: &'static str = T::NAME;
    fn link(&self, field: &'static str) -> Option<Link> {
        Some(Link::new(field, *self))
    }
}

impl<T: Entity> Reference for Option<Id<T>> {
    const TARGET: &'static str = T::NAME;
    fn link(&self, field: &'static str) -> Option<Link> {
        self.map(|id| Link::new(field, id))
    }
}

pub type Upgrade<T> = fn(u32, &[u8]) -> Result<T>;

pub fn encode(version: u32, value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = version.to_le_bytes().to_vec();
    bincode::serialize_into(&mut bytes, value)?;
    Ok(bytes)
}

pub fn decode<T: DeserializeOwned>(
    version: u32,
    bytes: &[u8],
    upgrade: Option<Upgrade<T>>,
) -> Result<T> {
    let (stored, body) = bytes.split_first_chunk().ok_or("missing record version")?;
    match (u32::from_le_bytes(*stored), upgrade) {
        (stored, _) if stored == version => decode_body(body),
        (stored, Some(upgrade)) if stored < version => upgrade(stored, body),
        (stored, _) => Err(format!("cannot read record version {stored}").into()),
    }
}

pub fn decode_body<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    Ok(bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(crate::MAX_RECORD as u64)
        .reject_trailing_bytes()
        .deserialize(body)?)
}
