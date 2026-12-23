use super::{Key, State, Value};
use crate::Result;

impl State {
    pub(super) fn advance(&mut self) -> Result<u64> {
        let next = self.source.revision()?;
        let old = self.revision;
        if old == next {
            return Ok(old);
        }
        // Never scan an unbounded backlog just to keep a cache warm.
        if let Some(changes) = self.source.changed_since(old, next)? {
            let mut reuse = Vec::new();
            for (key, value, size) in self.cache.entries() {
                let key = match *key {
                    Key::Location(name, id, r)
                        if r == old && !changes.contains_key(&(name.to_owned(), id)) =>
                    {
                        Key::Location(name, id, next)
                    }
                    Key::Page(name, group, r, cursor)
                        if r == old
                            && !changes
                                .iter()
                                .any(|((n, _), groups)| n == name && groups.contains(&group)) =>
                    {
                        Key::Page(name, group, next, cursor)
                    }
                    Key::Field(name, ref prefix, r, cursor)
                        if r == old && !changes.keys().any(|(n, _)| n == name) =>
                    {
                        Key::Field(name, prefix.clone(), next, cursor)
                    }
                    Key::Related(name, link, r, cursor)
                        if r == old && !changes.keys().any(|(n, _)| n == name) =>
                    {
                        Key::Related(name, link, next, cursor)
                    }
                    _ => continue,
                };
                reuse.push((key, Value::clone(value), size));
            }
            for (k, v, s) in reuse {
                self.cache.insert(k, v, s);
            }
        }
        self.revision = next;
        Ok(next)
    }
}

impl super::Peer {
    pub(crate) fn floor(&self) -> Result<u64> {
        let source = self.0.lock().unwrap().source.clone();
        source.floor()
    }

    pub fn snapshot_at(&self, revision: u64) -> Result<super::Snapshot> {
        if revision > self.0.lock().unwrap().revision {
            return Err("future revision".into());
        }
        Ok(super::Snapshot {
            peer: self.clone(),
            revision,
        })
    }
}
