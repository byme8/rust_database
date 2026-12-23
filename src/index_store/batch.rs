use super::{
    DELETED, IndexStore, Mutation, Tables,
    lease::{Alone, Held},
};
use crate::Result;
use redb::{ReadableTable, WriteTransaction};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

thread_local! {
    static HELD: RefCell<HashSet<*const IndexStore>> = RefCell::default();
}

impl IndexStore {
    pub(super) fn begin_write(&self) -> Result<Held<WriteTransaction>> {
        self.refuse_inside_transaction("nested write during ID allocation")?;
        self.0.begin_write()
    }

    pub(super) fn alone(&self) -> Result<Alone> {
        self.refuse_inside_transaction("shrink inside a transaction")?;
        self.0.alone()
    }

    fn refuse_inside_transaction(&self, message: &str) -> Result<()> {
        if HELD.with_borrow(|held| held.contains(&std::ptr::from_ref(self))) {
            return Err(message.into());
        }
        Ok(())
    }
}

/// Acquire the writer only when an ID is requested. Explicit batches can still
/// prepare concurrently. The guard belongs to the thread running the closure.
pub(crate) struct Batch {
    store: Arc<IndexStore>,
    writer: Option<Held<WriteTransaction>>,
    high: HashMap<&'static str, u64>,
    pub writes: Vec<Mutation>,
    guard: Option<WriterGuard>,
}

impl Batch {
    pub fn new(store: Arc<IndexStore>) -> Self {
        Self {
            store,
            writer: None,
            high: HashMap::new(),
            writes: Vec::new(),
            guard: None,
        }
    }

    pub(super) fn acquire(&mut self) -> Result<&WriteTransaction> {
        if self.writer.is_none() {
            self.writer = Some(self.store.begin_write()?);
            let key = Arc::as_ptr(&self.store);
            HELD.with_borrow_mut(|held| held.insert(key));
            self.guard = Some(WriterGuard(key));
        }
        Ok(self.writer.as_deref().unwrap())
    }

    fn next(&mut self, name: &'static str) -> Result<u64> {
        self.acquire()?;
        let last = match self.high.get(name) {
            Some(&last) => last,
            None => {
                let tx = self.writer.as_ref().unwrap();
                let table = tx.open_table(Tables::new(name).locations())?;
                let stored = table.last()?.map_or(0, |(key, _)| key.value().0);
                let tombstones = tx.open_table(DELETED)?;
                let deleted = tombstones
                    .range((name, 0)..=(name, u64::MAX))?
                    .next_back()
                    .transpose()?
                    .map_or(0, |(key, _)| key.value().1);
                let staged = self
                    .writes
                    .iter()
                    .filter(|w| w.name == name)
                    .map(|w| w.id)
                    .max()
                    .unwrap_or(0);
                stored.max(deleted).max(staged)
            }
        };
        last.checked_add(1)
            .ok_or_else(|| "collection ID space exhausted".into())
    }

    pub fn push(&mut self, write: Mutation) {
        if let Some(last) = self.high.get_mut(write.name) {
            *last = (*last).max(write.id);
        }
        self.writes.push(write);
    }

    pub fn create(&mut self, mut write: Mutation) -> Result<u64> {
        let id = self.next(write.name)?;
        write.id = id;
        self.high.insert(write.name, id);
        self.writes.push(write);
        Ok(id)
    }

    pub fn commit(mut self) -> Result<u64> {
        match self.writer.take() {
            Some(tx) => IndexStore::publish(tx, &self.writes),
            None => self.store.commit(&self.writes),
        }
    }

    pub(super) fn commit_without_revision(mut self) -> Result<()> {
        self.writer.take().ok_or("no writer")?.commit()
    }
}

struct WriterGuard(*const IndexStore);

impl Drop for WriterGuard {
    fn drop(&mut self) {
        HELD.with_borrow_mut(|held| held.remove(&self.0));
    }
}
