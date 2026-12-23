mod floor;

use super::{CHANGES, IndexStore, LOG, Tables, export::LINKS, relations::OUTGOING};
use crate::Result;
use floor::{Floor, Versions};
use redb::{ReadableTable, TableDefinition};
use std::collections::{BTreeMap, BTreeSet};

type Links = Vec<(String, String, u64)>;
type ReverseKey<'a> = (&'a str, &'a str, &'a str, u64, u64, u64);
const REVERSE: TableDefinition<ReverseKey<'_>, bool> = TableDefinition::new("index_v3_reverse");

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stored {
    pub group: u64,
    pub version: u64,
    pub body: Vec<u8>,
    pub links: Links,
}

fn ensure(valid: bool, message: &str) -> Result<()> {
    if valid {
        Ok(())
    } else {
        Err(format!("integrity: {message}").into())
    }
}

impl IndexStore {
    fn link_history(&self) -> Result<BTreeMap<(u64, String, u64), Links>> {
        let tx = self.0.begin_read()?;
        let mut all = BTreeMap::new();
        for row in tx.open_table(LINKS)?.iter()? {
            let (key, value) = row?;
            let (revision, name, id) = key.value();
            let mut links: Links = bincode::deserialize(value.value())?;
            links.sort();
            all.insert((revision, name.to_owned(), id), links);
        }
        Ok(all)
    }

    pub(crate) fn records_at(
        &self,
        names: &[&str],
        at: u64,
    ) -> Result<BTreeMap<(String, u64), Stored>> {
        let history = self.link_history()?;
        let tx = self.0.begin_read()?;
        let mut records = BTreeMap::new();
        for name in names {
            let tables = Tables::new(name);
            let bodies = tx.open_table(tables.bodies())?;
            for row in tx.open_table(tables.locations())?.iter()? {
                let (key, group) = row?;
                let (id, version) = key.value();
                if version > at {
                    continue;
                }
                let body = bodies.get((id, version))?.ok_or("integrity: no body")?;
                let links = history
                    .get(&(version, (*name).to_owned(), id))
                    .ok_or("integrity: no link history")?;
                records.insert(
                    ((*name).to_owned(), id),
                    Stored {
                        group: group.value(),
                        version,
                        body: body.value().to_vec(),
                        links: links.clone(),
                    },
                );
            }
        }
        Ok(records)
    }

    pub(crate) fn verify(&self, names: &[&str]) -> Result<()> {
        let floor = self.floor()?;
        let changes = self.changes()?;
        let known = changes.iter().all(|c| names.contains(&c.1.as_str()));
        ensure(known, "change in an unknown collection")?;

        let tx = self.0.begin_read()?;
        let mut head = 0;
        for row in tx.open_table(LOG)?.iter()? {
            let (revision, id) = row?;
            head += 1;
            ensure(revision.value() == head, "revision gap")?;
            ensure(
                head <= floor
                    || names
                        .iter()
                        .any(|n| changes.contains(&(head, (*n).to_owned(), id.value()))),
                "revision without its change",
            )?;
        }
        ensure(changes.iter().all(|c| c.0 <= head), "change after head")?;

        let deleted = self.tombstones()?;
        let mut versions = BTreeSet::new();
        for name in names {
            self.verify_collection(name, floor, &deleted, &mut versions)?;
        }
        self.verify_fields(floor, &versions)?;
        let survivors = Floor::new(floor, &versions)?;
        for ((name, id), at) in deleted {
            if at > floor {
                versions.insert((at, name, id));
            } else {
                let stored = versions.iter().any(|v| v.1 == name && v.2 == id);
                ensure(!stored, "forgotten record still stored")?;
            }
        }
        ensure(versions == changes, "versions differ from the change log")?;
        self.verify_links(&survivors, &changes)
    }

    fn verify_collection(
        &self,
        name: &str,
        floor: u64,
        deleted: &BTreeMap<(String, u64), u64>,
        versions: &mut Versions,
    ) -> Result<()> {
        let tx = self.0.begin_read()?;
        let tables = Tables::new(name);
        let mut keys = BTreeSet::new();
        let mut expected = BTreeMap::new();
        let mut last = None;
        let mut groups = BTreeMap::new();
        let mut own = Versions::new();
        for row in tx.open_table(tables.locations())?.iter()? {
            let (key, group) = row?;
            let ((id, revision), group) = (key.value(), group.value());
            keys.insert((id, revision));
            own.insert((revision, name.to_owned(), id));
            groups.insert(id, group);
            let previous = last.filter(|(i, _)| *i == id).map(|(_, g)| g);
            if previous != Some(group) {
                if let Some(old) = previous {
                    expected.insert((old, id, revision), false);
                }
                expected.insert((group, id, revision), true);
            }
            last = Some((id, group));
        }
        let mut bodies = BTreeSet::new();
        for row in tx.open_table(tables.bodies())?.iter()? {
            bodies.insert(row?.0.value());
        }
        for ((_, id), at) in deleted.iter().filter(|(k, at)| k.0 == name && **at > floor) {
            let group = groups
                .get(id)
                .ok_or("integrity: deletion of a missing record")?;
            expected.insert((*group, *id, *at), false);
        }
        let survivors = Floor::new(floor, &own)?;
        versions.extend(own);
        let mut edges = BTreeMap::new();
        for row in tx.open_table(tables.edges())?.iter()? {
            let (key, active) = row?;
            let ((group, id, revision), active) = (key.value(), active.value());
            let revision = survivors.row_revision(name, id, revision, active)?;
            let second = edges.insert((group, id, revision), active);
            ensure(second.is_none(), "superseded group row still stored")?;
        }
        ensure(bodies == keys, "bodies differ from locations")?;
        ensure(edges == expected, "group index differs from locations")
    }

    fn verify_links(&self, survivors: &Floor, changes: &Versions) -> Result<()> {
        let history = self.link_history()?;
        ensure(
            history.keys().eq(changes.iter()),
            "link history differs from the change log",
        )?;
        let mut current: BTreeMap<(String, u64), Links> = BTreeMap::new();
        let mut reverse = BTreeMap::new();
        for ((revision, name, id), links) in history {
            for (_, target, to) in &links {
                let exists = changes.iter().any(|(r, n, i)| {
                    (*r <= revision || revision <= survivors.at) && n == target && i == to
                });
                ensure(exists, "link to a missing record")?;
            }
            let old = current
                .insert((name.clone(), id), links.clone())
                .unwrap_or_default();
            let mut record = |link: &(String, String, u64), active| {
                let (field, target, to) = link.clone();
                reverse.insert((name.clone(), field, target, to, id, revision), active);
            };
            for link in old.iter().filter(|l| !links.contains(l)) {
                record(link, false);
            }
            for link in links.iter().filter(|l| !old.contains(l)) {
                record(link, true);
            }
        }

        let tx = self.0.begin_read()?;
        let mut stored = BTreeMap::new();
        for row in tx.open_table(REVERSE)?.iter()? {
            let (key, active) = row?;
            let (source, field, target, to, id, revision) = key.value();
            let active = active.value();
            let revision = survivors.row_revision(source, id, revision, active)?;
            let key = (source.into(), field.into(), target.into(), to, id, revision);
            let second = stored.insert(key, active);
            ensure(second.is_none(), "superseded relation row still stored")?;
        }
        ensure(stored == reverse, "reverse index differs from link history")?;

        let mut outgoing: BTreeMap<(String, u64), Links> = BTreeMap::new();
        let table = tx.open_multimap_table(OUTGOING)?;
        for (name, id) in current.keys() {
            for link in table.get((name.as_str(), *id))? {
                let link = link?;
                let (field, target, to) = link.value();
                outgoing.entry((name.clone(), *id)).or_default().push((
                    field.into(),
                    target.into(),
                    to,
                ));
            }
        }
        current.retain(|_, links| !links.is_empty());
        ensure(outgoing == current, "outgoing links differ from history")
    }
}
