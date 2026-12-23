use super::{
    CHANGES, DELETED, IndexStore, LOG, Tables, export::LINKS, fields, head, relations::REVERSE,
    slice::Position, staging,
};
use crate::{Database, Result, field::Keys};
use redb::{ReadTransaction, ReadableTable, Table, TableDefinition, WriteTransaction};
use std::{
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
};

pub(super) const FLOOR: TableDefinition<u8, u64> = TableDefinition::new("forget_floor_v1");
pub(super) const DONE: TableDefinition<u8, (u64, &str, u64)> =
    TableDefinition::new("forget_done_v1");
const ROWS_PER_STEP: usize = 1000;

type LinkKey = (String, String, u64);

pub(super) fn initialize(tx: &WriteTransaction) -> Result<()> {
    tx.open_table(FLOOR)?;
    tx.open_table(DONE)?;
    Ok(())
}

pub(super) fn floor(table: &impl ReadableTable<u8, u64>) -> Result<u64> {
    Ok(table.get(0)?.map_or(0, |floor| floor.value()))
}

pub(super) fn require(tx: &ReadTransaction, at: u64, message: &str) -> Result<()> {
    if at < floor(&tx.open_table(FLOOR)?)? {
        return Err(message.into());
    }
    Ok(())
}

impl Database {
    pub fn forget_before(&self, revision: u64) -> Result<u64> {
        let floor = self.0.raise_floor(revision)?;
        while self.0.forget_step()? {}
        Ok(floor)
    }

    pub fn floor(&self) -> Result<u64> {
        self.0.floor()
    }
}

impl IndexStore {
    pub(crate) fn floor(&self) -> Result<u64> {
        floor(&self.0.begin_read()?.open_table(FLOOR)?)
    }

    fn raise_floor(&self, revision: u64) -> Result<u64> {
        let tx = self.begin_write()?;
        if revision > head(&tx.open_table(LOG)?)? {
            return Err("revision not yet available".into());
        }
        let current = floor(&tx.open_table(FLOOR)?)?;
        if revision <= current {
            return Ok(current);
        }
        tx.open_table(FLOOR)?.insert(0, revision)?;
        staging::discard(&tx)?;
        tx.commit()?;
        Ok(revision)
    }

    fn forget_step(&self) -> Result<bool> {
        let tx = self.begin_write()?;
        let rows = pending(&tx)?;
        let Some((revision, name, id)) = rows.last() else {
            return Ok(false);
        };
        tx.open_table(DONE)?
            .insert(0, (*revision, name.as_str(), *id))?;
        staging::discard(&tx)?;
        {
            let mut removal = Removal::open(&tx)?;
            for (revision, name, id) in &rows {
                removal.supersede(*revision, name, *id)?;
            }
            removal.finish()?;
        }
        tx.commit()?;
        Ok(rows.len() == ROWS_PER_STEP)
    }
}

fn pending(tx: &WriteTransaction) -> Result<Vec<Position>> {
    let floor = floor(&tx.open_table(FLOOR)?)?;
    let done = tx.open_table(DONE)?;
    let last = done.get(0)?;
    let lower = last
        .as_ref()
        .map_or(Unbounded, |last| Excluded(last.value()));
    let changes = tx.open_table(CHANGES)?;
    let mut rows = Vec::new();
    for row in changes
        .range::<(u64, &str, u64)>((lower, Unbounded))?
        .take(ROWS_PER_STEP)
    {
        let (key, _) = row?;
        let (revision, name, id) = key.value();
        if revision > floor {
            break;
        }
        rows.push((revision, name.to_owned(), id));
    }
    Ok(rows)
}

struct Removal<'a> {
    tx: &'a WriteTransaction,
    changes: Table<'a, (u64, &'static str, u64), ()>,
    deleted: Table<'a, (&'static str, u64), u64>,
    values: Table<'a, (&'static str, u64, u64), &'static [u8]>,
    keys: Table<'a, (&'static [u8], u64, u64), bool>,
    links: Table<'a, (u64, &'static str, u64), &'static [u8]>,
    reverse: Table<'a, (&'static str, &'static str, &'static str, u64, u64, u64), bool>,
    without_links: BTreeMap<String, BTreeMap<u64, u64>>,
}

impl<'a> Removal<'a> {
    fn open(tx: &'a WriteTransaction) -> Result<Self> {
        Ok(Self {
            tx,
            changes: tx.open_table(CHANGES)?,
            deleted: tx.open_table(DELETED)?,
            values: tx.open_table(fields::VALUES)?,
            keys: tx.open_table(fields::EDGES)?,
            links: tx.open_table(LINKS)?,
            reverse: tx.open_table(REVERSE)?,
            without_links: BTreeMap::new(),
        })
    }

    fn supersede(&mut self, revision: u64, name: &str, id: u64) -> Result<()> {
        let tables = Tables::new(name);
        let mut locations = self.tx.open_table(tables.locations())?;
        let mut bodies = self.tx.open_table(tables.bodies())?;
        let mut groups = self.tx.open_table(tables.edges())?;
        let superseded = locations
            .range((id, 0)..(id, revision))?
            .map(|row| -> Result<_> {
                let (key, group) = row?;
                Ok((key.value().1, group.value()))
            })
            .collect::<Result<Vec<_>>>()?;
        for (version, group) in superseded {
            locations.remove((id, version))?;
            bodies.remove((id, version))?;
            self.changes.remove((version, name, id))?;
            let rows = groups.range((group, id, 0)..=(group, id, revision))?;
            for at in obsolete(rows.map(|row| {
                let (key, active) = row?;
                Ok((key.value().2, active.value()))
            }))? {
                groups.remove((group, id, at))?;
            }
            self.forget_keys(version, name, id, revision)?;
            self.forget_links(version, name, id, revision)?;
        }
        let deletion = self
            .deleted
            .get((name, id))?
            .is_some_and(|at| at.value() == revision);
        if deletion {
            self.changes.remove((revision, name, id))?;
            self.links.remove((revision, name, id))?;
        }
        Ok(())
    }

    fn forget_keys(&mut self, version: u64, name: &str, id: u64, through: u64) -> Result<()> {
        let keys: Keys = match self.values.remove((name, id, version))? {
            Some(stored) => bincode::deserialize(stored.value())?,
            None => return Ok(()),
        };
        for (key, _) in &keys {
            let key = key.as_slice();
            let rows = self.keys.range((key, id, 0)..=(key, id, through))?;
            for at in obsolete(rows.map(|row| {
                let (key, active) = row?;
                Ok((key.value().2, active.value()))
            }))? {
                self.keys.remove((key, id, at))?;
            }
        }
        Ok(())
    }

    fn forget_links(&mut self, version: u64, name: &str, id: u64, through: u64) -> Result<()> {
        let links: Vec<LinkKey> = match self.links.remove((version, name, id))? {
            Some(stored) => bincode::deserialize(stored.value())?,
            None => {
                self.without_links
                    .entry(name.to_owned())
                    .or_default()
                    .insert(id, through);
                return Ok(());
            }
        };
        for link in &links {
            self.reduce_reverse(name, link, id, through)?;
        }
        Ok(())
    }

    fn reduce_reverse(
        &mut self,
        name: &str,
        (field, target, to): &LinkKey,
        id: u64,
        through: u64,
    ) -> Result<()> {
        let key = |at| (name, field.as_str(), target.as_str(), *to, id, at);
        let rows = self.reverse.range(key(0)..=key(through))?;
        for at in obsolete(rows.map(|row| {
            let (key, active) = row?;
            Ok((key.value().5, active.value()))
        }))? {
            self.reverse.remove(key(at))?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        for (name, records) in std::mem::take(&mut self.without_links) {
            let mut edges = Vec::new();
            for row in self.reverse.range((name.as_str(), "", "", 0, 0, 0)..)? {
                let (key, _) = row?;
                let (source, field, target, to, id, _) = key.value();
                if source != name {
                    break;
                }
                if let Some(&through) = records.get(&id) {
                    edges.push(((field.to_owned(), target.to_owned(), to), id, through));
                }
            }
            edges.dedup();
            for (link, id, through) in &edges {
                self.reduce_reverse(&name, link, *id, *through)?;
            }
        }
        Ok(())
    }
}

fn obsolete(rows: impl Iterator<Item = Result<(u64, bool)>>) -> Result<Vec<u64>> {
    let mut rows = rows.collect::<Result<Vec<_>>>()?;
    if rows.last().is_some_and(|(_, active)| *active) {
        rows.pop();
    }
    Ok(rows.into_iter().map(|(revision, _)| revision).collect())
}
