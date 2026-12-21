//! Current outgoing targets let us retract previous edges without decoding bodies.
//! Reverse membership history lets pinned snapshots keep using their own revision.
use super::{IndexStore, Mutation, Tables, location};
use crate::{Link, Result};
use redb::{MultimapTableDefinition, TableDefinition, WriteTransaction};
use std::collections::BTreeMap;

type Outgoing<'a> = (&'a str, &'a str, u64);
type ReverseKey<'a> = (&'a str, &'a str, &'a str, u64, u64, u64);
pub(super) const OUTGOING: MultimapTableDefinition<(&str, u64), Outgoing<'_>> =
    MultimapTableDefinition::new("index_v3_outgoing");
const REVERSE: TableDefinition<ReverseKey<'_>, bool> = TableDefinition::new("index_v3_reverse");

pub(super) fn initialize(tx: &WriteTransaction) -> Result<()> {
    tx.open_multimap_table(OUTGOING)?;
    tx.open_table(REVERSE)?;
    Ok(())
}

pub(super) fn apply(tx: &WriteTransaction, writes: &[Mutation], revision: u64) -> Result<()> {
    let mut outgoing = tx.open_multimap_table(OUTGOING)?;
    let mut reverse = tx.open_table(REVERSE)?;
    for write in writes {
        let mut new = BTreeMap::new();
        for link in &write.links {
            if link.field.trim().is_empty() || link.target.trim().is_empty() {
                return Err("empty relation field or target".into());
            }
            if new.insert(link.field, (link.target, link.id)).is_some() {
                return Err("duplicate relation field".into());
            }
            // All staged locations are visible inside this transaction, even
            // when the target was inserted after its source.
            let locations = tx.open_table(Tables::new(link.target).locations())?;
            if location(&locations, link.id, revision)?.is_none() {
                return Err("missing relation target".into());
            }
        }
        let source = (write.name, write.id);
        for previous in outgoing.remove_all(source)? {
            let previous = previous?;
            let (field, target, id) = previous.value();
            if new.get(field).copied() == Some((target, id)) {
                new.remove(field);
            } else {
                reverse.insert((write.name, field, target, id, write.id, revision), false)?;
            }
        }
        for link in &write.links {
            outgoing.insert(source, (link.field, link.target, link.id))?;
            if new.contains_key(link.field) {
                reverse.insert(
                    (
                        write.name,
                        link.field,
                        link.target,
                        link.id,
                        write.id,
                        revision,
                    ),
                    true,
                )?;
            }
        }
    }
    Ok(())
}

impl IndexStore {
    pub(crate) fn related(
        &self,
        source: &str,
        link: Link,
        at: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        let tx = self.read_at(at)?;
        let reverse = tx.open_table(REVERSE)?;
        let key = |id, rev| (source, link.field, link.target, link.id, id, rev);
        let mut ids = Vec::new();
        let mut cursor = after;
        while ids.len() < limit {
            let start = match cursor {
                None => 0,
                Some(u64::MAX) => break,
                Some(id) => id + 1,
            };
            let mut candidates = reverse.range(key(start, 0)..=key(u64::MAX, u64::MAX))?;
            let Some((candidate, _)) = candidates.next().transpose()? else {
                break;
            };
            let id = candidate.value().4;
            cursor = Some(id);
            let mut history = reverse.range(key(id, 0)..=key(id, at))?;
            if history
                .next_back()
                .transpose()?
                .is_some_and(|(_, active)| active.value())
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}
