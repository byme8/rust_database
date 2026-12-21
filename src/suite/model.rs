use super::{NAMES, NODE, Node, RAW, TAG, Tag};
use crate::{Database, Entity, Id, Link, Record, RemoteSnapshot, Result, Snapshot};
use std::collections::BTreeMap;

pub(super) type State = BTreeMap<(usize, u64), Row>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub group: u64,
    pub version: u64,
    pub body: Vec<u8>,
    pub parent: Option<u64>,
    pub tag: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Write {
    pub collection: usize,
    pub id: u64,
    pub group: u64,
    pub expected: Option<u64>,
    pub parent: Option<u64>,
    pub tag: Option<u64>,
    pub text: Vec<u8>,
}

impl Write {
    pub fn node(&self) -> Node {
        Node {
            parent: self.parent,
            tag: self.tag,
            text: self.text.clone(),
        }
    }

    fn body(&self) -> Result<Vec<u8>> {
        match self.collection {
            NODE => self.node().encode(),
            _ => Ok(self.text.clone()),
        }
    }
}

pub(super) fn apply(state: &State, writes: &[Write]) -> Result<Option<State>> {
    let revision = state.values().map(|r| r.version).max().unwrap_or(0) + 1;
    let mut next = state.clone();
    for write in writes {
        let key = (write.collection, write.id);
        if state.get(&key).map(|r| r.version) != write.expected {
            return Ok(None);
        }
        let row = Row {
            group: write.group,
            version: revision,
            body: write.body()?,
            parent: write.parent.filter(|_| write.collection == NODE),
            tag: write.tag.filter(|_| write.collection == NODE),
        };
        if next
            .insert(key, row)
            .is_some_and(|old| old.version == revision)
        {
            return Ok(None);
        }
    }
    let linked = next.values().all(|row| {
        row.parent.is_none_or(|id| next.contains_key(&(NODE, id)))
            && row.tag.is_none_or(|id| next.contains_key(&(TAG, id)))
    });
    Ok((linked && !writes.is_empty()).then_some(next))
}

pub(super) fn commit(db: &Database, writes: &[Write]) -> Result<u64> {
    if let [write] = writes
        && write.collection == RAW
    {
        return match write.expected {
            None => db.insert(write.id, write.group, &write.text),
            Some(version) => db.update(write.id, version, write.group, &write.text),
        };
    }
    db.transaction(|tx| {
        for write in writes {
            let (id, group) = (write.id, write.group);
            match (write.collection, write.expected) {
                (NODE, None) => tx.collection::<Node>()?.insert(id, group, &write.node())?,
                (NODE, Some(v)) => tx
                    .collection::<Node>()?
                    .update(id, v, group, &write.node())?,
                (TAG, None) => {
                    tx.collection::<Tag>()?
                        .insert(id, group, &Tag(write.text.clone()))?
                }
                (TAG, Some(v)) => {
                    tx.collection::<Tag>()?
                        .update(id, v, group, &Tag(write.text.clone()))?
                }
                _ => return Err("raw records have no batch API".into()),
            }
        }
        Ok(())
    })
}

pub(super) trait View {
    fn at(&self) -> u64;
    fn record(&self, collection: usize, id: u64) -> Result<Option<Record>>;
    fn group(
        &self,
        collection: usize,
        group: u64,
        after: Option<u64>,
        n: usize,
    ) -> Result<Vec<u64>>;
    fn children(&self, field: usize, id: u64, after: Option<u64>, n: usize) -> Result<Vec<u64>>;
}

impl View for Snapshot {
    fn at(&self) -> u64 {
        self.revision()
    }
    fn record(&self, collection: usize, id: u64) -> Result<Option<Record>> {
        self.read_record(NAMES[collection], id)
    }
    fn group(
        &self,
        collection: usize,
        group: u64,
        after: Option<u64>,
        n: usize,
    ) -> Result<Vec<u64>> {
        self.read_ids(NAMES[collection], group, after, n)
    }
    fn children(&self, field: usize, id: u64, after: Option<u64>, n: usize) -> Result<Vec<u64>> {
        let link = match field {
            NODE => Link::new("parent", Id::<Node>::new(id)),
            _ => Link::new("tag", Id::<Tag>::new(id)),
        };
        self.read_related(Node::NAME, link, after, n)
    }
}

impl View for RemoteSnapshot {
    fn at(&self) -> u64 {
        self.revision()
    }
    fn record(&self, collection: usize, id: u64) -> Result<Option<Record>> {
        self.get_raw(NAMES[collection], id)
    }
    fn group(
        &self,
        collection: usize,
        group: u64,
        after: Option<u64>,
        n: usize,
    ) -> Result<Vec<u64>> {
        self.collection_ids(NAMES[collection], group, after, n)
    }
    fn children(&self, field: usize, id: u64, after: Option<u64>, n: usize) -> Result<Vec<u64>> {
        let ids = match field {
            NODE => self.related::<Node, _>("parent", Id::<Node>::new(id), after, n)?,
            _ => self.related::<Node, _>("tag", Id::<Tag>::new(id), after, n)?,
        };
        Ok(ids.into_iter().map(Id::raw).collect())
    }
}

type Page<'a> = dyn Fn(Option<u64>, usize) -> Result<Vec<u64>> + 'a;

fn check_pages(what: &str, expected: &[u64], page: &Page<'_>) -> Result<()> {
    assert_eq!(page(None, 1000)?, expected, "{what}");
    let mut paged = Vec::new();
    loop {
        let next = page(paged.last().copied(), 2)?;
        let done = next.len() < 2;
        paged.extend(next);
        if done || paged.len() > expected.len() {
            break;
        }
    }
    assert_eq!(paged, expected, "{what}, two at a time");
    Ok(())
}

pub(super) fn check(view: &impl View, state: &State, ids: &[u64], groups: u64) -> Result<()> {
    let at = view.at();
    for (collection, name) in NAMES.iter().enumerate() {
        for id in ids {
            let expected = state.get(&(collection, *id)).map(|row| Record {
                id: *id,
                group: row.group,
                version: row.version,
                body: row.body.clone(),
            });
            let actual = view.record(collection, *id)?;
            assert_eq!(actual, expected, "{name}/{id} at {at}");
        }
        for group in 0..groups {
            let expected: Vec<_> = state
                .iter()
                .filter(|((c, _), row)| *c == collection && row.group == group)
                .map(|((_, id), _)| *id)
                .collect();
            check_pages(
                &format!("{name} group {group} at {at}"),
                &expected,
                &|after, n| view.group(collection, group, after, n),
            )?;
        }
    }
    for field in [NODE, TAG] {
        for target in ids {
            let expected: Vec<_> = state
                .iter()
                .filter(|(_, row)| {
                    let link = if field == NODE { row.parent } else { row.tag };
                    link == Some(*target)
                })
                .map(|((_, id), _)| *id)
                .collect();
            check_pages(
                &format!("links to {}/{target} at {at}", NAMES[field]),
                &expected,
                &|after, n| view.children(field, *target, after, n),
            )?;
        }
    }
    Ok(())
}
