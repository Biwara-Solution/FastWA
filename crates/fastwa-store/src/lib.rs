#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod crypto;
mod db;
mod error;
mod keys;
mod sessions;
mod writer;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::Connection;
use zeroize::Zeroizing;

pub use crypto::MasterKey;
pub use db::SCHEMA_VERSION;
pub use error::Error;
pub use keys::ApiKeyInfo;
pub use sessions::SessionNetwork;

pub struct Store {
    reader: Mutex<Connection>,
    writer: writer::Writer,
    keyring: Arc<crypto::Keyring>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let writer = writer::Writer::start(db::open(path)?)?;
        Ok(Self {
            reader: Mutex::new(db::open_reader(path)?),
            writer,
            keyring: Arc::default(),
        })
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn write<T, F>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    {
        self.writer.write(work).await
    }

    #[must_use]
    pub fn commit_count(&self) -> u64 {
        self.writer.commits()
    }

    pub fn schema_version(&self) -> Result<usize, Error> {
        db::schema_version(&self.reader())
    }

    pub fn is_sealed(&self) -> bool {
        self.keyring.is_sealed()
    }

    pub async fn unseal(&self, master: MasterKey) -> Result<(), Error> {
        let key = self
            .write(move |conn| crypto::load_or_create_data_key(conn, &master))
            .await?;
        self.keyring.install(key);
        Ok(())
    }

    pub async fn rotate_master_key(&self, new_master: MasterKey) -> Result<(), Error> {
        let keyring = Arc::clone(&self.keyring);
        self.write(move |conn| keyring.rewrap(conn, &new_master))
            .await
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
