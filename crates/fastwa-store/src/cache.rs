use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;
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
    hits: u64,
    misses: u64,
    entries: BTreeMap<Arc<str>, Entry>,
    order: BTreeMap<u64, Arc<str>>,
    generations: HashMap<Arc<str>, u64>,
}

fn cost(key: &str, value: &[u8]) -> usize {
    key.len() * 2 + value.len() + ENTRY_OVERHEAD
}

fn session_of(id: &str) -> &str {
    id.split('\0').next().unwrap_or(id)
}

impl ByteLru {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            tick: 0,
            hits: 0,
            misses: 0,
            entries: BTreeMap::new(),
            order: BTreeMap::new(),
            generations: HashMap::new(),
        }
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn generation(&self, session: &str) -> u64 {
        self.generations.get(session).copied().unwrap_or(0)
    }

    pub fn bump(&mut self, session: &str) {
        *self.generations.entry(Arc::from(session)).or_default() += 1;
    }

    pub fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let Some(entry) = self.entries.get_mut(key) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        let name = self.order.remove(&entry.tick)?;
        self.tick += 1;
        entry.tick = self.tick;
        self.order.insert(self.tick, name);
        Some(entry.value.to_vec())
    }

    pub fn insert_if_current(&mut self, generation: u64, key: &str, value: Vec<u8>) -> bool {
        if self.generation(session_of(key)) != generation {
            return false;
        }
        self.insert(key, value);
        true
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

    pub fn remove_prefix(&mut self, prefix: &str) -> usize {
        let doomed: Vec<Arc<str>> = self
            .entries
            .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
            .map(|(key, _)| key)
            .take_while(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        let visited = doomed.len();
        for key in doomed {
            self.remove(&key);
        }
        visited
    }

    fn drop_entry(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.used -= cost(key, &entry.value);
        }
    }
}
