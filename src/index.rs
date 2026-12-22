pub struct Index<T> {
    pub(crate) name: &'static str,
    pub(crate) unique: bool,
    pub(crate) extract: Extract<T>,
    definition: &'static str,
}

pub(crate) enum Extract<T> {
    Bytes(fn(&T) -> Vec<u8>),
    Ordered(bool, fn(&T) -> (u64, u64)),
    Partitioned(bool, fn(&T) -> (Vec<u8>, u64)),
}

impl<T> Index<T> {
    const fn declare(name: &'static str, unique: bool, extract: Extract<T>) -> Self {
        Self {
            name,
            unique,
            extract,
            definition: "",
        }
    }
    pub const fn partitioned(
        name: &'static str,
        descending: bool,
        extract: fn(&T) -> (Vec<u8>, u64),
    ) -> Self {
        Self::declare(name, false, Extract::Partitioned(descending, extract))
    }
    pub const fn ascending(name: &'static str, extract: fn(&T) -> (u64, u64)) -> Self {
        Self::declare(name, false, Extract::Ordered(false, extract))
    }
    pub const fn descending(name: &'static str, extract: fn(&T) -> (u64, u64)) -> Self {
        Self::declare(name, false, Extract::Ordered(true, extract))
    }
    pub const fn new(name: &'static str, extract: fn(&T) -> Vec<u8>) -> Self {
        Self::declare(name, false, Extract::Bytes(extract))
    }
    pub const fn unique(name: &'static str, extract: fn(&T) -> Vec<u8>) -> Self {
        Self::declare(name, true, Extract::Bytes(extract))
    }
    pub const fn defined_by(mut self, definition: &'static str) -> Self {
        self.definition = definition;
        self
    }

    pub(crate) fn stored_form(&self) -> String {
        let kind = match self.extract {
            Extract::Ordered(true, _) | Extract::Partitioned(true, _) => 'D',
            Extract::Ordered(false, _) | Extract::Partitioned(false, _) => 'A',
            Extract::Bytes(_) if self.unique => 'U',
            Extract::Bytes(_) => 'I',
        };
        match self.definition {
            "" => format!("{kind}{}", self.name),
            definition => format!("{kind}{}={definition}", self.name),
        }
    }
}
