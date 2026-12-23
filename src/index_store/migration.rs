use super::{
    CHANGES, DELETED, LOG, Lease, Mutation, Tables, fields,
    forget::{FLOOR, floor},
    head, ledger, location,
    metadata::SCHEMA,
    relations,
    staging::{Phase, swap},
};
use crate::{
    Builder, Entity, Link, Result,
    field::{self, Keys},
    schema::{self, Readable, Schema, codec, links_may_differ, reject_unversioned_change},
};
use redb::{ReadableTable, TableDefinition, WriteTransaction};
use std::{any::TypeId, collections::BTreeMap, path::Path};

type Extract = fn(&[u8]) -> Result<(Keys, Vec<Link>)>;
pub(crate) struct Registration {
    pub name: &'static str,
    pub ty: TypeId,
    pub codec: fn() -> Result<String>,
    pub readable: fn() -> Result<Readable>,
    extract: Extract,
}
impl Registration {
    pub fn new<T: Entity>() -> Self {
        Self {
            name: T::NAME,
            ty: TypeId::of::<T>(),
            codec: schema::declared::<T>,
            readable: Readable::of::<T>,
            extract: |bytes| {
                let value = T::decode(bytes)?;
                Ok((field::keys(&value)?, value.links()))
            },
        }
    }
}

pub(super) const PROGRESS: TableDefinition<u8, &[u8]> =
    TableDefinition::new("migration_progress_v1");

impl Builder {
    /// Rebuild declared field indexes in bounded steps. Returns true once active.
    /// Close existing handles before each step. The previous schema remains usable
    /// between calls and additional commits are included before activation.
    pub fn migrate_indexes(self, path: impl AsRef<Path>, max_revisions: u64) -> Result<bool> {
        let (revision, latest) = self.migrate_step(path.as_ref(), max_revisions)?;
        Ok(revision == latest)
    }

    pub(crate) fn migrate_step(&self, path: &Path, max_revisions: u64) -> Result<(u64, u64)> {
        if max_revisions == 0 {
            return Err("migration needs a positive revision budget".into());
        }
        let mut target = Schema::new();
        let mut extractors = BTreeMap::new();
        let mut readable = BTreeMap::new();
        for entry in &self.types {
            readable.insert(entry.name, (entry.readable)()?);
            extractors.insert(entry.name, entry.extract);
            if target.insert(entry.name.into(), (entry.codec)()?).is_some() {
                return Err("duplicate collection".into());
            }
        }
        if !path.is_file() {
            return Err("no database to migrate".into());
        }
        let lease = Lease::shared(path, self.cache)?;
        let tx = lease.begin_write()?;
        ledger::reject_undeclared(&tx.open_table(ledger::APPLIED)?, &self.declared())?;
        let source: Schema = bincode::deserialize(
            tx.open_table(SCHEMA)?
                .get(0)?
                .ok_or("missing source schema")?
                .value(),
        )?;
        let latest = head(&tx.open_table(LOG)?)?;
        if source == target {
            return Ok((latest, latest));
        }
        reject_unversioned_change(&source, &target)?;
        for (name, old) in &source {
            let new = target
                .get(name)
                .ok_or_else(|| format!("{name} is stored here: register it or retire it"))?;
            if !readable[name.as_str()].reads(old) {
                let ((old, _), (new, _)) = (codec(old), codec(new));
                return Err(format!("{name}: {new} does not declare that it reads {old}").into());
            }
        }
        let relations = links_may_differ(&source, &target);
        if relations {
            extractors.insert("", |_| Ok(Default::default()));
        } else {
            extractors.retain(|name, _| target[*name].contains('\0'));
        }
        let mut progress = tx.open_table(PROGRESS)?;
        let prior = progress
            .get(0)?
            .map(|v| bincode::deserialize::<(Schema, u64)>(v.value()))
            .transpose()?;
        let start = match prior {
            Some((schema, at)) if schema == target => at,
            _ => 0,
        };
        let end = latest.min(start.saturating_add(max_revisions));
        if start > latest {
            return Err("migration progress exceeds writer revision".into());
        }
        swap(&tx, Phase::Prepare { resume: start != 0 }, relations)?;
        if end > start {
            replay(&tx, (start, end), &extractors, relations)?;
        }
        let done = end == latest;
        let phase = if done { Phase::Activate } else { Phase::Save };
        swap(&tx, phase, relations)?;
        if done {
            if relations {
                relations::require_live_targets(&tx)?;
            }
            tx.open_table(SCHEMA)?
                .insert(0, bincode::serialize(&target)?.as_slice())?;
            progress.remove(0)?;
        } else {
            progress.insert(0, bincode::serialize(&(target, end))?.as_slice())?;
        }
        drop(progress);
        tx.commit()?;
        Ok((end, latest))
    }
}

fn replay(
    tx: &WriteTransaction,
    (start, end): (u64, u64),
    extractors: &BTreeMap<&'static str, Extract>,
    relations: bool,
) -> Result<()> {
    let stage = |writes: &[Mutation], revision| {
        if relations {
            relations::connect(tx, writes, revision)?;
        }
        fields::apply(tx, writes, revision)
    };
    let floor = floor(&tx.open_table(FLOOR)?)?;
    let changes = tx.open_table(CHANGES)?;
    let deletes = tx.open_table(DELETED)?;
    let mut revision = start;
    let mut writes = Vec::new();
    for row in changes.range((start + 1, "", 0)..)? {
        let (key, _) = row?;
        let (r, name, id) = key.value();
        if r > end {
            break;
        }
        if revision != r {
            if revision.checked_add(1) != Some(r) && r - 1 > floor {
                return Err("migration change log gap".into());
            }
            stage(&writes, revision)?;
            writes.clear();
            revision = r;
        }
        let Some((&name, extract)) = extractors.get_key_value(name) else {
            continue;
        };
        let t = Tables::new(name);
        let expected =
            location(&tx.open_table(t.locations())?, id, r - 1)?.map(|(_, version)| version);
        let delete = deletes.get((name, id))?.is_some_and(|d| d.value() == r);
        let (fields, links) = if delete {
            Default::default()
        } else {
            let bodies = tx.open_table(t.bodies())?;
            let body = bodies
                .get((id, r))?
                .ok_or("missing body during index backfill")?;
            extract(body.value())?
        };
        writes.push(Mutation {
            name,
            id,
            expected,
            delete,
            fields,
            group: 0,
            body: vec![],
            links,
        });
    }
    if revision != end && end > floor {
        return Err("migration change log incomplete".into());
    }
    stage(&writes, revision)
}
