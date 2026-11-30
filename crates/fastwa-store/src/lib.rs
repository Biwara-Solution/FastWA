#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod audit;
mod backup;
mod cache;
mod crypto;
mod db;
mod dead;
mod error;
mod files;
mod keys;
mod metrics;
mod moves;
mod outbox;
mod readers;
mod recent;
mod sends;
mod sessions;
mod signal;
pub mod statements;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

pub use audit::{AuditNote, AuditRow};
pub use crypto::MasterKey;
pub use db::SCHEMA_VERSION;
pub use dead::DeadLetter;
pub use error::Error;
pub use files::{InboundFile, NewInboundFile};
pub use keys::{ADMIN_ID, ADMIN_SCOPE, ApiKeyInfo, NewKey};
pub use metrics::{OutboxStats, SignalCacheStats};
pub use moves::SessionBundle;
pub use outbox::PreparedCommit;
pub use sessions::SessionNetwork;

pub const SIGNAL_CACHE_BYTES: usize = 64 * 1024 * 1024;

pub struct Store {
    path: PathBuf,
    readers: Arc<readers::Readers>,
    writer: writer::Writer,
    keyring: Arc<crypto::Keyring>,
    key_mac_secret: Zeroizing<Vec<u8>>,
    argon2_permits: tokio::sync::Semaphore,
    admin_digests: Mutex<keys::AdminDigests>,
    signal_cache: signal::SharedCache,
    dead_letters_moved: AtomicU64,
    outbox_undecodable: AtomicU64,
    recent_contracted: Arc<AtomicBool>,
    outbox_pending: outbox::PendingOutbox,
    clock: Arc<dyn fastwa_core::port::Clock>,
    settings_generation: Arc<AtomicU64>,
}

struct WallClock;

#[async_trait::async_trait]
impl fastwa_core::port::Clock for WallClock {
    fn now_millis(&self) -> fastwa_core::port::UnixMillis {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            })
    }

    async fn sleep(&self, duration: std::time::Duration) {
        tokio::time::sleep(duration).await;
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::open_with_signal_budget(path, SIGNAL_CACHE_BYTES)
    }

    pub fn open_with_signal_budget(path: &Path, budget: usize) -> Result<Self, Error> {
        backup::sweep_snapshots(path);
        let conn = db::open(path)?;
        let key_mac_secret = keys::load_mac_secret(&conn)?;
        let outbox_pending = outbox::PendingOutbox::load(&conn)?;
        let recent_contracted = Arc::new(AtomicBool::new(recent::is_contracted(&conn)?));
        let writer = writer::Writer::start(conn)?;
        Ok(Self {
            path: path.to_owned(),
            readers: Arc::new(readers::Readers::open(path)?),
            writer,
            keyring: Arc::default(),
            key_mac_secret,
            argon2_permits: tokio::sync::Semaphore::new(keys::ARGON2_PERMITS),
            admin_digests: Mutex::default(),
            signal_cache: Arc::new(Mutex::new(cache::ByteLru::new(budget))),
            dead_letters_moved: AtomicU64::new(0),
            outbox_undecodable: AtomicU64::new(0),
            recent_contracted,
            outbox_pending,
            clock: Arc::new(WallClock),
            settings_generation: Arc::default(),
        })
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn fastwa_core::port::Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn settings_generation(&self) -> u64 {
        self.settings_generation.load(Ordering::SeqCst)
    }

    pub(crate) async fn write_settings<T, F>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    {
        let generation = Arc::clone(&self.settings_generation);
        self.writer
            .write_then(work, move || {
                generation.fetch_add(1, Ordering::SeqCst);
            })
            .await
    }

    pub(crate) fn now_millis(&self) -> i64 {
        i64::try_from(self.clock.now_millis()).unwrap_or(i64::MAX)
    }

    pub(crate) fn now_secs(&self) -> i64 {
        self.now_millis() / 1000
    }

    fn signal_cache(&self) -> MutexGuard<'_, cache::ByteLru> {
        signal::lock_cache(&self.signal_cache)
    }

    #[must_use]
    pub fn signal_cache_bytes(&self) -> usize {
        self.signal_cache().used()
    }

    #[must_use]
    pub fn signal_cache_stats(&self) -> SignalCacheStats {
        let cache = self.signal_cache();
        SignalCacheStats {
            used: cache.used() as u64,
            budget: cache.budget() as u64,
            hits: cache.hits(),
            misses: cache.misses(),
        }
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.readers.checkout()
    }

    pub(crate) async fn read<T, F>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    {
        let readers = Arc::clone(&self.readers);
        spawn_blocking(move || work(&readers.checkout()))
            .await
            .map_err(|_| Error::WriterStopped)?
    }

    pub async fn write<T, F>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    {
        self.writer.write(work).await
    }

    pub async fn optimize(&self) -> Result<(), Error> {
        self.write(|conn| {
            conn.execute_batch("PRAGMA optimize")?;
            Ok(())
        })
        .await
    }

    pub async fn verify_integrity(&self) -> Result<(), Error> {
        let verdict: String = self
            .read(|conn| {
                conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))
                    .map_err(db::classify)
            })
            .await?;
        if verdict == "ok" {
            Ok(())
        } else {
            Err(Error::StoreCorrupt(verdict))
        }
    }

    #[must_use]
    pub fn writer_alive(&self) -> bool {
        self.writer.alive()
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
        self.rotate_master_key_noted(new_master, None).await
    }

    pub async fn rotate_master_key_noted(
        &self,
        new_master: MasterKey,
        note: Option<AuditNote>,
    ) -> Result<(), Error> {
        let keyring = Arc::clone(&self.keyring);
        self.write(move |conn| {
            keyring.rewrap(conn, &new_master)?;
            audit::record_note(conn, note.as_ref())
        })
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

    pub fn keyed_hash(&self, label: &str, value: &str) -> Result<Vec<u8>, Error> {
        self.keyring.mac(label, value)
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
