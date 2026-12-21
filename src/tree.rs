//! Immutable B+ tree. Each internal entry pairs a child's minimum full key
//! with its block hash. Only the search path is rewritten on an update.
use crate::{
    Result,
    segments::{Blocks, Hash},
};

mod page;
use page::{Entry, Page};

#[cfg(test)]
mod tests;

pub(crate) fn lookup(
    store: &dyn Blocks,
    root: Option<Hash>,
    key: &[u8],
) -> Result<Option<Vec<u8>>> {
    let Some(root) = root else { return Ok(None) };
    let mut page = Page::load(store, root)?;
    loop {
        if key < page.entries[0].0.as_slice() {
            return Ok(None);
        }
        let i = page.route(key);
        if page.height == 0 {
            let (found, value) = page.entries.swap_remove(i);
            return Ok((key == found).then_some(value));
        }
        page = page.child(store, i)?;
    }
}

pub(crate) fn set(
    store: &dyn Blocks,
    root: Option<Hash>,
    key: &[u8],
    value: Option<&[u8]>,
) -> Result<Option<Hash>> {
    let mut page = match root {
        Some(hash) => Page::load(store, hash)?,
        None => Page {
            height: 0,
            entries: Vec::new(),
        },
    };
    let mut path = Vec::new();
    while page.height > 0 {
        let i = page.route(key);
        let child = page.child(store, i)?;
        path.push((page, i));
        page = child;
    }
    match (
        page.entries
            .binary_search_by(|row| row.0.as_slice().cmp(key)),
        value,
    ) {
        (Err(_), None) => return Ok(root),
        (Ok(i), Some(v)) if page.entries[i].1 == v => return Ok(root),
        (Ok(i), Some(v)) => page.entries[i].1 = v.to_vec(),
        (Err(i), Some(v)) => page.entries.insert(i, (key.to_vec(), v.to_vec())),
        (Ok(i), None) => {
            page.entries.remove(i);
        }
    }
    // Empty leaves are removed; sparse pages can stay in place without
    // fetching unrelated siblings. Preserve the height of every subtree.
    while let Some((mut parent, i)) = path.pop() {
        parent.entries.splice(i..=i, page.persist(store)?);
        page = parent;
    }
    if page.height > 0 && page.entries.len() == 1 {
        return Ok(Some(page.hash_at(0)?));
    }
    let height = page.height;
    let mut entries = page.persist(store)?;
    if entries.len() > 1 {
        entries = Page {
            height: height + 1,
            entries,
        }
        .persist(store)?;
    }
    entries
        .pop()
        .map(|entry| Ok(entry.1.as_slice().try_into()?))
        .transpose()
}

pub(crate) fn scan(
    store: &dyn Blocks,
    root: Option<Hash>,
    prefix: &[u8],
    after: Option<&[u8]>,
    limit: usize,
) -> Result<Vec<Entry>> {
    let Some(root) = root.filter(|_| limit > 0) else {
        return Ok(vec![]);
    };
    let start = prefix.max(after.unwrap_or_default());
    if !start.starts_with(prefix) {
        return Ok(vec![]);
    }
    let mut scan = Scan {
        prefix,
        start,
        after,
        limit,
        rows: vec![],
    };
    scan.visit(store, Page::load(store, root)?)?;
    Ok(scan.rows)
}

struct Scan<'a> {
    prefix: &'a [u8],
    start: &'a [u8],
    after: Option<&'a [u8]>,
    limit: usize,
    rows: Vec<Entry>,
}

impl Scan<'_> {
    // Return true when a later subtree cannot contribute to this page.
    fn visit(&mut self, store: &dyn Blocks, page: Page) -> Result<bool> {
        let start = page.route(self.start);
        if page.height > 0 {
            for i in start..page.entries.len() {
                let low = page.entries[i].0.as_slice();
                if low > self.prefix && !low.starts_with(self.prefix) {
                    return Ok(true);
                }
                if self.visit(store, page.child(store, i)?)? {
                    return Ok(true);
                }
            }
        } else {
            for (key, value) in page.entries.into_iter().skip(start) {
                if key.as_slice() < self.start || Some(key.as_slice()) == self.after {
                    continue;
                }
                if !key.starts_with(self.prefix) {
                    return Ok(true);
                }
                self.rows.push((key, value));
                if self.rows.len() == self.limit {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

pub(crate) fn children(store: &dyn Blocks, hash: Hash) -> Result<Vec<Hash>> {
    let page = Page::load(store, hash)?;
    if page.height == 0 {
        return Ok(Vec::new());
    }
    (0..page.entries.len()).map(|i| page.hash_at(i)).collect()
}

pub(crate) fn build(
    store: &dyn Blocks,
    entries: std::collections::BTreeMap<Vec<u8>, Vec<u8>>,
) -> Result<Option<Hash>> {
    let mut level: Vec<_> = entries.into_iter().collect();
    let mut height = 0;
    while !level.is_empty() {
        let mut parents = Vec::new();
        for chunk in level.chunks(page::FANOUT) {
            parents.extend(
                Page {
                    height,
                    entries: chunk.to_vec(),
                }
                .persist(store)?,
            );
        }
        if parents.len() == 1 {
            return Ok(Some(parents[0].1.as_slice().try_into()?));
        }
        level = parents;
        height += 1;
    }
    Ok(None)
}
