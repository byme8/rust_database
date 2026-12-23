use super::{
    CHANGES, LOG, Tables, export, fields, forget, ledger, metadata, migration, relations, requests,
    staging,
};
use crate::{MAX_RECORD, Result};
use redb::{
    Database, Key, MultimapTableDefinition, MultimapTableHandle, ReadTransaction, ReadableDatabase,
    ReadableMultimapTable, ReadableTable, TableDefinition, TableHandle, Value, WriteTransaction,
};

const BYTES_PER_COMMIT: usize = (8 << 20) - 2 * MAX_RECORD;

type GoOn<'a> = &'a dyn Fn() -> bool;

pub(super) fn duplicate(from: &Database, to: &Database, go_on: GoOn) -> Result<bool> {
    let from = from.begin_read()?;
    for table in from.list_tables()? {
        if !duplicate_table(table.name(), &from, to, go_on)? {
            return Ok(false);
        }
    }
    for table in from.list_multimap_tables()? {
        if !duplicate_table(table.name(), &from, to, go_on)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn duplicate_table(name: &str, from: &ReadTransaction, to: &Database, go_on: GoOn) -> Result<bool> {
    let live = staging::live_name(name);
    if let Some(layout) = fixed().into_iter().find(|layout| layout.name() == live) {
        return layout.duplicate(name, from, to, go_on);
    }
    if let Some(collection) = collection_of(name) {
        let tables = Tables::new(collection);
        let layouts: [&dyn Layout; 3] = [&tables.locations(), &tables.bodies(), &tables.edges()];
        if let Some(layout) = layouts.into_iter().find(|layout| layout.name() == name) {
            return layout.duplicate(name, from, to, go_on);
        }
    }
    Err(format!("cannot shrink a database with the unknown table {name}").into())
}

fn collection_of(table: &str) -> Option<&str> {
    let stem = ["_locations", "_bodies", "_edges"]
        .into_iter()
        .find_map(|suffix| table.strip_suffix(suffix))?;
    if stem == "index_v1" {
        return Some("");
    }
    stem.strip_prefix("collection_")
}

fn fixed() -> [&'static dyn Layout; 18] {
    [
        &LOG,
        &CHANGES,
        &forget::FLOOR,
        &forget::DONE,
        &metadata::SCHEMA,
        &metadata::TIMES,
        &metadata::DELETED,
        &fields::VALUES,
        &fields::UNIQUE,
        &fields::EDGES,
        &relations::OUTGOING,
        &relations::INCOMING,
        &relations::REVERSE,
        &export::LINKS,
        &export::ID,
        &requests::RECEIPTS,
        &ledger::APPLIED,
        &migration::PROGRESS,
    ]
}

trait Layout {
    fn name(&self) -> &str;
    fn duplicate(
        &self,
        name: &str,
        from: &ReadTransaction,
        to: &Database,
        go_on: GoOn,
    ) -> Result<bool>;
}

impl<K: Key + 'static, V: Value + 'static> Layout for TableDefinition<'_, K, V> {
    fn name(&self) -> &str {
        TableHandle::name(self)
    }

    fn duplicate(
        &self,
        name: &str,
        from: &ReadTransaction,
        to: &Database,
        go_on: GoOn,
    ) -> Result<bool> {
        let layout = TableDefinition::<K, V>::new(name);
        let source = from.open_table(layout)?;
        let mut rows = source.iter()?;
        commit_steps(to, go_on, |tx| {
            let mut target = tx.open_table(layout)?;
            let mut bytes = 0;
            for row in rows.by_ref() {
                let (key, value) = row?;
                let (key, value) = (key.value(), value.value());
                bytes += K::as_bytes(&key).as_ref().len() + V::as_bytes(&value).as_ref().len();
                target.insert(key, value)?;
                if bytes >= BYTES_PER_COMMIT {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }
}

impl<K: Key + 'static, V: Key + 'static> Layout for MultimapTableDefinition<'_, K, V> {
    fn name(&self) -> &str {
        MultimapTableHandle::name(self)
    }

    fn duplicate(
        &self,
        name: &str,
        from: &ReadTransaction,
        to: &Database,
        go_on: GoOn,
    ) -> Result<bool> {
        let layout = MultimapTableDefinition::<K, V>::new(name);
        let source = from.open_multimap_table(layout)?;
        let mut rows = source.iter()?;
        commit_steps(to, go_on, |tx| {
            let mut target = tx.open_multimap_table(layout)?;
            let mut bytes = 0;
            for row in rows.by_ref() {
                let (key, values) = row?;
                for value in values {
                    let value = value?;
                    let (key, value) = (key.value(), value.value());
                    bytes += K::as_bytes(&key).as_ref().len() + V::as_bytes(&value).as_ref().len();
                    target.insert(key, value)?;
                }
                if bytes >= BYTES_PER_COMMIT {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }
}

fn commit_steps(
    to: &Database,
    go_on: GoOn,
    mut step: impl FnMut(&WriteTransaction) -> Result<bool>,
) -> Result<bool> {
    loop {
        let tx = to.begin_write()?;
        let more = step(&tx)?;
        tx.commit()?;
        if !go_on() {
            return Ok(false);
        }
        if !more {
            return Ok(true);
        }
    }
}
