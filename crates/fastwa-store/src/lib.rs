#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod crypto;
mod db;
mod error;

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;
use zeroize::Zeroizing;

pub use crypto::MasterKey;
pub use db::SCHEMA_VERSION;
pub use error::Error;

pub struct Store {
    conn: Mutex<Connection>,
    keyring: crypto::Keyring,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, Error> {
        Ok(Self {
            conn: Mutex::new(db::open(path)?),
            keyring: crypto::Keyring::default(),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn schema_version(&self) -> Result<usize, Error> {
        db::schema_version(&self.conn())
    }

    pub fn is_sealed(&self) -> bool {
        self.keyring.is_sealed()
    }

    pub fn unseal(&self, master: &MasterKey) -> Result<(), Error> {
        self.keyring.unseal(&self.conn(), master)
    }

    pub fn rotate_master_key(&self, new_master: &MasterKey) -> Result<(), Error> {
        self.keyring.rewrap(&self.conn(), new_master)
    }

    pub fn seal_secret(
        &self,
        column: &str,
        row_id: &str,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.keyring.seal(column, row_id, plaintext)
    }

    pub fn open_secret(
        &self,
        column: &str,
        row_id: &str,
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.keyring.open(column, row_id, sealed)
    }
}
