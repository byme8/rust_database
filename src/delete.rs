//! Optional, explicit per-operation policies. Unlisted relationships remain restricted.
use crate::{Database, Entity, Id, Link, Result, Snapshot, index_store::Mutation};
use std::collections::{BTreeMap, HashSet};

type Key = (&'static str, u64);
type Clear = Box<dyn Fn(&mut Mutation, Link) -> Result<()>>;
struct Rule {
    source: &'static str,
    target: &'static str,
    field: &'static str,
    validate: fn(&Snapshot) -> Result<()>,
    clear: Option<Clear>,
}

fn rule<S: Entity, T: Entity>(field: &'static str, clear: Option<Clear>) -> Rule {
    Rule {
        source: S::NAME,
        target: T::NAME,
        field,
        clear,
        validate: |view| {
            view.collection::<S>()?;
            view.collection::<T>()?;
            Ok(())
        },
    }
}

/// Explicit policy applied to one conditional deletion and its dependents.
#[must_use]
pub struct DeletePlan<'a> {
    db: &'a Database,
    rules: Vec<Rule>,
}

impl Database {
    pub fn delete_plan(&self) -> DeletePlan<'_> {
        DeletePlan {
            db: self,
            rules: Vec::new(),
        }
    }
}

impl DeletePlan<'_> {
    /// Delete each S referring to a deleted T through the given field.
    pub fn cascade<S: Entity, T: Entity>(mut self, field: &'static str) -> Self {
        self.rules.push(rule::<S, T>(field, None));
        self
    }

    /// Clear the optional field on each surviving S that referred to a deleted T.
    pub fn set_null<S: Entity, T: Entity>(
        mut self,
        field: &'static str,
        access: fn(&mut S) -> &mut Option<Id<T>>,
    ) -> Self {
        let clear = move |write: &mut Mutation, link: Link| {
            let mut item = S::decode(&write.body)?;
            let mut expected = item.links();
            let position = expected
                .iter()
                .position(|old| *old == link)
                .ok_or("missing optional link")?;
            expected.remove(position);
            let slot = access(&mut item);
            if slot.take() != Some(Id::new(link.id)) {
                return Err("unexpected optional reference".into());
            }
            let links = item.links();
            if expected.len() != links.len() || !expected.iter().all(|l| links.contains(l)) {
                return Err("accessor did not clear the requested link".into());
            }
            write.body = item.encode()?;
            write.fields = crate::field::keys(&item)?;
            write.links = links;
            Ok(())
        };
        self.rules.push(rule::<S, T>(field, Some(Box::new(clear))));
        self
    }

    /// Traverse a pinned graph, then revalidate every affected version and
    /// incoming edge in one ordinary atomic writer transaction.
    pub fn delete<T: Entity>(self, id: Id<T>, expected: u64) -> Result<u64> {
        let view = self.db.peer(0)?.snapshot();
        view.collection::<T>()?;
        let mut policy = HashSet::new();
        for r in &self.rules {
            (r.validate)(&view)?;
            if r.field.trim().is_empty() || !policy.insert((r.source, r.field, r.target)) {
                return Err("empty or duplicate deletion policy".into());
            }
        }
        let root = (T::NAME, id.raw());
        let mut writes = BTreeMap::from([(root, Mutation::deletion(root.0, root.1, expected))]);
        let mut todo = vec![root];
        let mut edited_bytes = 0usize;
        while let Some((target, id)) = todo.pop() {
            for rule in self.rules.iter().filter(|r| r.target == target) {
                let link = Link {
                    field: rule.field,
                    target,
                    id,
                };
                let mut after = None;
                loop {
                    let sources = view.read_related(rule.source, link, after, 64)?;
                    if sources.is_empty() {
                        break;
                    }
                    after = sources.last().copied();
                    for source in sources {
                        let key = (rule.source, source);
                        if writes.get(&key).is_some_and(|w| w.delete) {
                            continue;
                        }
                        if writes.len() >= 4096 && !writes.contains_key(&key) {
                            return Err("delete plan exceeds 4096 records".into());
                        }
                        if let Some(clear) = &rule.clear {
                            let write = edit(&view, &mut writes, key)?;
                            clear(write, link)?;
                            edited_bytes = edited_bytes.saturating_add(write.body.len());
                            if edited_bytes > 32 << 20 {
                                return Err("set-null edits exceed 32 MiB".into());
                            }
                        } else {
                            let (_, version) = self
                                .db
                                .0
                                .locate(rule.source, source, view.revision())?
                                .ok_or("missing cascade source")?;
                            writes.insert(key, Mutation::deletion(rule.source, source, version));
                            todo.push(key);
                        }
                    }
                }
            }
        }
        self.db.transaction(move |tx| {
            for w in writes.into_values() {
                tx.batch.push(w);
            }
            Ok(())
        })
    }
}

fn edit<'a>(
    view: &Snapshot,
    writes: &'a mut BTreeMap<Key, Mutation>,
    (name, id): Key,
) -> Result<&'a mut Mutation> {
    use std::collections::btree_map::Entry;
    Ok(match writes.entry((name, id)) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let row = view
                .read_record(name, id)?
                .ok_or("missing set-null source")?;
            entry.insert(Mutation {
                name,
                id,
                group: row.group,
                expected: Some(row.version),
                body: row.body,
                fields: vec![],
                links: vec![],
                delete: false,
            })
        }
    })
}
