use super::{IndexStore, Mutation};
use crate::{Result, field::Keys, manifest, segments::Blocks, tree};
use redb::{ReadableTable, TableDefinition, WriteTransaction};

type Version<'a> = (&'a str, u64, u64);
pub(super) const VALUES: TableDefinition<Version<'_>, &[u8]> =
    TableDefinition::new("field_values_v1");
pub(super) const UNIQUE: TableDefinition<&[u8], u64> = TableDefinition::new("field_unique_v1");
pub(super) const EDGES: TableDefinition<(&[u8], u64, u64), bool> =
    TableDefinition::new("field_edges_v1");

pub(super) fn initialize(tx: &WriteTransaction) -> Result<()> {
    tx.open_table(VALUES)?;
    tx.open_table(UNIQUE)?;
    tx.open_table(EDGES)?;
    Ok(())
}

pub(super) fn apply(tx: &WriteTransaction, writes: &[Mutation], rev: u64) -> Result<()> {
    if !writes.iter().any(|w| !w.fields.is_empty() || w.delete) {
        return Ok(());
    }
    let mut values = tx.open_table(VALUES)?;
    let mut unique = tx.open_table(UNIQUE)?;
    let mut edges = tx.open_table(EDGES)?;
    // Release every old claim first so two records can exchange values atomically.
    for w in writes {
        if let Some(old) = w.expected
            && let Some(data) = values.get((w.name, w.id, old))?
        {
            let previous: Keys = bincode::deserialize(data.value())?;
            for (key, exclusive) in previous {
                if exclusive {
                    unique.remove(key.as_slice())?;
                }
                edges.insert((key.as_slice(), w.id, rev), false)?;
            }
        }
    }
    for w in writes {
        if w.fields.is_empty() {
            continue;
        }
        for (key, exclusive) in &w.fields {
            if *exclusive && unique.insert(key.as_slice(), w.id)?.is_some() {
                return Err(format!("unique index conflict in {}", w.name).into());
            }
            edges.insert((key.as_slice(), w.id, rev), true)?;
        }
        values.insert(
            (w.name, w.id, rev),
            bincode::serialize(&w.fields)?.as_slice(),
        )?;
    }
    Ok(())
}

impl IndexStore {
    pub(crate) fn field_page(
        &self,
        prefix: &[u8],
        at: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        let tx = self.read_at(at)?;
        let edges = tx.open_table(EDGES)?;
        let mut ids = Vec::new();
        let mut cursor = after;
        while ids.len() < limit {
            let start = match cursor {
                None => 0,
                Some(u64::MAX) => break,
                Some(id) => id + 1,
            };
            let Some((key, _)) = edges
                .range((prefix, start, 0)..=(prefix, u64::MAX, u64::MAX))?
                .next()
                .transpose()?
            else {
                break;
            };
            let id = key.value().1;
            cursor = Some(id);
            if edges
                .range((prefix, id, 0)..=(prefix, id, at))?
                .next_back()
                .transpose()?
                .is_some_and(|(_, v)| v.value())
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

#[derive(Default)]
pub(super) struct Difference {
    removed: Keys,
    current: Keys,
}

pub(super) fn difference(
    values: &redb::ReadOnlyTable<Version<'_>, &[u8]>,
    key: Version<'_>,
    latest_only: bool,
) -> Result<Difference> {
    let (name, id, _) = key;
    let keys = |bytes: &[u8]| -> Result<Keys> { Ok(bincode::deserialize(bytes)?) };
    let current = values
        .get(key)?
        .map(|v| keys(v.value()))
        .transpose()?
        .unwrap_or_default();
    let mut removed = Keys::new();
    if !latest_only
        && let Some((_, data)) = values.range((name, id, 0)..key)?.next_back().transpose()?
    {
        removed = keys(data.value())?;
        removed.retain(|(prefix, _)| !current.iter().any(|(p, _)| p == prefix));
    }
    Ok(Difference { removed, current })
}

pub(super) fn publish(
    change: Difference,
    id: u64,
    head: &mut manifest::Manifest,
    blocks: &dyn Blocks,
    mut sorted: Option<&mut std::collections::BTreeMap<Vec<u8>, Vec<u8>>>,
) -> Result<()> {
    for (prefix, _) in change.removed {
        let key = manifest::key(&prefix, id);
        head.recent = tree::set(blocks, head.recent, &key, Some(&[]))?;
    }
    for (prefix, _) in change.current {
        let key = manifest::key(&prefix, id);
        if let Some(sorted) = &mut sorted {
            sorted.insert(key, vec![1]);
        } else {
            head.recent = tree::set(blocks, head.recent, &key, Some(&[1]))?;
        }
    }
    Ok(())
}
