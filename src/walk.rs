use crate::{
    Result,
    cache::Cache,
    manifest::{Entry, Manifest},
    segments::{Blocks, Hash},
    tree,
};

const REMEMBERED: usize = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Index,
    History,
    Body,
}

pub(crate) struct Walker<'a> {
    blocks: &'a dyn Blocks,
    seen: Cache<(Kind, Hash), ()>,
}

impl<'a> Walker<'a> {
    pub fn new(blocks: &'a dyn Blocks) -> Self {
        Self {
            blocks,
            seen: Cache::new(REMEMBERED),
        }
    }

    fn first_visit(&mut self, kind: Kind, hash: Hash) -> bool {
        self.seen.get(&(kind, hash)).is_none()
    }

    fn visited(&mut self, kind: Kind, hash: Hash) {
        self.seen.insert((kind, hash), (), 1);
    }

    fn tree(&mut self, root: Option<Hash>, kind: Kind) -> Result<()> {
        let mut work: Vec<_> = root.into_iter().collect();
        while let Some(hash) = work.pop() {
            if !self.first_visit(kind, hash) {
                continue;
            }
            let children = tree::children(self.blocks, hash)?;
            if children.is_empty() && kind == Kind::Index {
                self.bodies(hash)?;
            }
            work.extend(children);
            self.visited(kind, hash);
        }
        Ok(())
    }

    fn bodies(&mut self, leaf: Hash) -> Result<()> {
        for (_, bytes) in tree::scan(self.blocks, Some(leaf), &[0], None, usize::MAX)? {
            if bytes.is_empty() {
                continue;
            }
            let entry: Entry = bincode::deserialize(&bytes)?;
            if self.first_visit(Kind::Body, entry.body) {
                self.blocks.get(entry.body)?;
                self.visited(Kind::Body, entry.body);
            }
        }
        Ok(())
    }

    fn revision(&mut self, manifest: &Manifest) -> Result<()> {
        self.tree(manifest.base, Kind::Index)?;
        self.tree(manifest.recent, Kind::Index)?;
        self.tree(manifest.history, Kind::History)
    }

    pub fn read_every_block(&mut self, head: &Manifest) -> Result<()> {
        archived(self.blocks, head, |old| self.revision(&old))?;
        self.revision(head)
    }
}

pub(crate) fn archived(
    blocks: &dyn Blocks,
    head: &Manifest,
    mut visit: impl FnMut(Manifest) -> Result<()>,
) -> Result<()> {
    let mut cursor: Option<Vec<u8>> = None;
    let mut expected = None;
    loop {
        let entries = tree::scan(blocks, head.history, b"", cursor.as_deref(), 16)?;
        if entries.is_empty() {
            break;
        }
        for (key, value) in entries {
            let old = Manifest::decode(&value)?;
            old.precedes(head)?;
            if old.revision >= head.revision
                || old.revision.to_be_bytes().as_slice() != key
                || expected.is_some_and(|r| r != old.revision)
            {
                return Err("invalid published history".into());
            }
            expected = Some(old.revision + 1);
            cursor = Some(key);
            visit(old)?;
        }
    }
    if expected.is_some_and(|r| r != head.revision) {
        return Err("missing published history".into());
    }
    Ok(())
}
