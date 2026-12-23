use crate::{Entity, Id, schema::FINGERPRINT_LENGTH};
use sha2::{Digest, Sha256};
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime},
};

#[diagnostic::on_unimplemented(
    message = "`{Self}` is stored in an entity but does not describe its layout",
    note = "add #[derive(Layout)] to `{Self}`, or #[opaque] to the field if you do not own the type"
)]
pub trait Layout: 'static {
    fn describe(shape: &mut Shape);
}

#[derive(Default)]
pub struct Shape {
    text: String,
    visited: Vec<TypeId>,
}

impl Shape {
    pub fn text(&mut self, text: &str) {
        self.text.push_str(text);
    }

    pub fn nested<T: Layout + ?Sized>(&mut self) {
        let id = TypeId::of::<T>();
        match self.visited.iter().position(|seen| *seen == id) {
            Some(position) => self.text(&format!("^{position}")),
            None => {
                self.visited.push(id);
                T::describe(self);
            }
        }
    }
}

pub fn fingerprinted<T: Layout>(codec: &str) -> String {
    let mut shape = Shape::default();
    T::describe(&mut shape);
    let hash = Sha256::digest(shape.text);
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{codec}#{}", &hex[..FINGERPRINT_LENGTH])
}

macro_rules! named {
    ($($t:ty),*) => {$(
        impl Layout for $t {
            fn describe(shape: &mut Shape) {
                shape.text(stringify!($t));
            }
        }
    )*};
}
named!(
    u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64
);
named!(bool, char, String, str, (), PathBuf, Duration, SystemTime);

macro_rules! container {
    ($($name:ident<$($t:ident),*>),* $(,)?) => {$(
        impl<$($t: Layout),*> Layout for $name<$($t),*> {
            fn describe(shape: &mut Shape) {
                shape.text(concat!(stringify!($name), "<"));
                $(shape.nested::<$t>(); shape.text(",");)*
                shape.text(">");
            }
        }
    )*};
}
container!(
    Option<T>,
    Vec<T>,
    VecDeque<T>,
    BTreeSet<T>,
    BTreeMap<K, V>,
);

macro_rules! hashed {
    ($($name:ident<$($t:ident),*>),*) => {$(
        impl<$($t: Layout,)* S: 'static> Layout for $name<$($t,)* S> {
            fn describe(shape: &mut Shape) {
                shape.text(concat!(stringify!($name), "<"));
                $(shape.nested::<$t>(); shape.text(",");)*
                shape.text(">");
            }
        }
    )*};
}
hashed!(HashSet<T>, HashMap<K, V>);

macro_rules! transparent {
    ($($name:ident),*) => {$(
        impl<T: Layout + ?Sized> Layout for $name<T> {
            fn describe(shape: &mut Shape) {
                shape.nested::<T>();
            }
        }
    )*};
}
transparent!(Box, Rc, Arc);

macro_rules! tuple {
    ($($t:ident),*) => {
        impl<$($t: Layout),*> Layout for ($($t,)*) {
            fn describe(shape: &mut Shape) {
                shape.text("(");
                $(shape.nested::<$t>(); shape.text(",");)*
                shape.text(")");
            }
        }
    };
}
tuple!(A);
tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);
tuple!(A, B, C, D, E);
tuple!(A, B, C, D, E, F);

impl<T: Layout, const N: usize> Layout for [T; N] {
    fn describe(shape: &mut Shape) {
        shape.text(&format!("[{N};"));
        shape.nested::<T>();
        shape.text("]");
    }
}

impl<T: Entity> Layout for Id<T> {
    fn describe(shape: &mut Shape) {
        shape.text(&format!("Id<{}>", T::NAME));
    }
}
