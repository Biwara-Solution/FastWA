use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;

use crate::{Error, db};

const POOL_SIZE: usize = 4;

pub(crate) struct Readers {
    slots: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl Readers {
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let slots = (0..POOL_SIZE)
            .map(|_| db::open_reader(path).map(Mutex::new))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            slots,
            next: AtomicUsize::new(0),
        })
    }

    pub(crate) fn checkout(&self) -> MutexGuard<'_, Connection> {
        if let Some(free) = self.slots.iter().find_map(|slot| slot.try_lock().ok()) {
            return free;
        }
        let turn = self.next.fetch_add(1, Ordering::Relaxed) % self.slots.len();
        self.slots[turn]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
