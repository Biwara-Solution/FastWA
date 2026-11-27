#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod db;
mod error;

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use rusqlite::Connection;

pub use db::SCHEMA_VERSION;
pub use error::Error;

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, Error> {
        Ok(Self {
            conn: Mutex::new(db::open(path)?),
        })
    }

    pub fn schema_version(&self) -> Result<usize, Error> {
        db::schema_version(&self.conn.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
