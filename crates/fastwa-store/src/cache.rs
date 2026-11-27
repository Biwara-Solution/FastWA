use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use zeroize::Zeroizing;

const ENTRY_OVERHEAD: usize = 96;

struct Entry {
    tick: u64,
    value: Zeroizing<Vec<u8>>,
}

pub struct ByteLru {
    budget: usize,
    used: usize,
    tick: u64,
    entries: HashMap<Arc<str>, Entry>,
    order: BTreeMap<u64, Arc<str>>,
}

fn cost(key: &str, value: &[u8]) -> usize {
    key.len() * 2 + value.len() + ENTRY_OVERHEAD
}

impl ByteLru {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let entry = self.entries.get_mut(key)?;
        let name = self.order.remove(&entry.tick)?;
        self.tick += 1;
        entry.tick = self.tick;
        self.order.insert(self.tick, name);
        Some(entry.value.to_vec())
    }

    pub fn insert(&mut self, key: &str, value: Vec<u8>) {
        self.remove(key);
        let size = cost(key, &value);
        if size > self.budget {
            return;
        }
        while self.used + size > self.budget {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.drop_entry(&oldest);
        }
        self.tick += 1;
        let name: Arc<str> = Arc::from(key);
        self.order.insert(self.tick, Arc::clone(&name));
        self.entries.insert(
            name,
            Entry {
                tick: self.tick,
                value: Zeroizing::new(value),
            },
        );
        self.used += size;
    }

    pub fn remove(&mut self, key: &str) {
        if let Some(entry) = self.entries.get(key) {
            self.order.remove(&entry.tick);
            self.drop_entry(key);
        }
    }

    pub fn remove_prefix(&mut self, prefix: &str) {
        let doomed: Vec<Arc<str>> = self
            .entries
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        for key in doomed {
            self.remove(&key);
        }
    }

    fn drop_entry(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.used -= cost(key, &entry.value);
        }
    }
}
