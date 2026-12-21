use std::collections::HashMap;
use std::hash::Hash;

struct Entry<K, V> {
    value: V,
    bytes: usize,
    older: Option<K>,
    newer: Option<K>,
}

/// Peer-local LRU. The budget measures caller-supplied payload sizes, excluding
/// bookkeeping and any values held independently by readers. Empty entries
/// still consume one budget unit so a cache of misses cannot grow unbounded.
pub(crate) struct Cache<K, V> {
    entries: HashMap<K, Entry<K, V>>,
    oldest: Option<K>,
    newest: Option<K>,
    budget: usize,
    used: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> Cache<K, V> {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            oldest: None,
            newest: None,
            budget,
            used: 0,
        }
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (&K, &V, usize)> {
        self.entries.iter().map(|(k, e)| (k, &e.value, e.bytes))
    }
    pub(crate) fn used(&self) -> usize {
        self.used
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<V> {
        let entry = self.entries.get(key)?;
        let value = entry.value.clone();
        if entry.newer.is_some() {
            self.unlink(key);
            self.promote(key.clone());
        }
        Some(value)
    }

    pub(crate) fn insert(&mut self, key: K, value: V, bytes: usize) {
        // Discard stale values even if the replacement cannot be cached.
        if self.entries.contains_key(&key) {
            self.remove(&key);
        }
        let bytes = bytes.max(1);
        if bytes > self.budget {
            return;
        }
        while self.used > self.budget - bytes {
            let oldest = self
                .oldest
                .clone()
                .expect("positive usage requires an entry");
            self.remove(&oldest);
        }
        self.entries.insert(
            key.clone(),
            Entry {
                value,
                bytes,
                older: None,
                newer: None,
            },
        );
        self.used += bytes;
        self.promote(key);
    }

    fn remove(&mut self, key: &K) {
        self.unlink(key);
        self.used -= self.entries.remove(key).unwrap().bytes;
    }

    // All links name live entries. Only removal and promotion change the list.
    fn unlink(&mut self, key: &K) {
        let entry = self.entries.get_mut(key).unwrap();
        let older = entry.older.take();
        let newer = entry.newer.take();
        if let Some(prev) = &older {
            self.entries.get_mut(prev).unwrap().newer = newer.clone();
        } else {
            self.oldest = newer.clone();
        }
        if let Some(next) = &newer {
            self.entries.get_mut(next).unwrap().older = older;
        } else {
            self.newest = older;
        }
    }

    fn promote(&mut self, key: K) {
        if let Some(prev) = &self.newest {
            self.entries.get_mut(prev).unwrap().newer = Some(key.clone());
        } else {
            self.oldest = Some(key.clone());
        }
        let entry = self.entries.get_mut(&key).unwrap();
        entry.older = self.newest.replace(key);
    }
}

#[cfg(test)]
mod tests {
    use super::Cache;

    #[test]
    fn reads_protect_entries_and_one_insert_can_evict_several() {
        let mut cache = Cache::new(6);
        for id in 1..=3 {
            cache.insert(id, id, 2);
        }
        assert_eq!(cache.get(&2), Some(2));
        cache.insert(4, 4, 4);
        assert_eq!(cache.used(), 6);
        assert_eq!(cache.get(&1), None);
        assert_eq!(cache.get(&3), None);
        assert_eq!(cache.get(&2), Some(2));
        assert_eq!(cache.get(&4), Some(4));
    }

    #[test]
    fn oversized_replacement_invalidates_only_its_key() {
        let mut cache = Cache::new(5);
        cache.insert(1, "original", 2);
        cache.insert(2, "other", 3);
        cache.insert(1, "large", usize::MAX);
        assert_eq!(cache.get(&1), None);
        assert_eq!(cache.get(&2), Some("other"));
        assert_eq!(cache.used(), 3);
    }

    #[test]
    fn zero_budget_disables_caching_and_empty_entries_are_bounded() {
        let mut disabled = Cache::new(0);
        disabled.insert(1, (), 0);
        assert_eq!(disabled.used(), 0);
        assert_eq!(disabled.get(&1), None);
        let mut cache = Cache::new(1);
        cache.insert(1, (), 0);
        cache.insert(2, (), 0);
        assert_eq!(cache.get(&1), None);
        assert_eq!(cache.get(&2), Some(()));
        assert_eq!(cache.used(), 1);
    }

    #[test]
    fn replacement_updates_weight_and_recency() {
        let mut cache = Cache::new(4);
        cache.insert(1, "old", 2);
        cache.insert(2, "other", 2);
        cache.insert(1, "new", 1);
        assert_eq!(cache.used(), 3);
        cache.insert(3, "third", 3);
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&1), Some("new"));
        assert_eq!(cache.used(), 4);
    }
}
