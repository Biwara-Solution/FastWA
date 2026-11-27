use fastwa_core::domain::DomainError;
use fastwa_core::port::StoreError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database file failed its integrity check: {0}")]
    StoreCorrupt(String),
    #[error("database schema version {found} is newer than the {supported} this build supports")]
    SchemaTooNew { found: usize, supported: usize },
    #[error("store is sealed until the master key is delivered")]
    Sealed,
    #[error("the master key does not open this store")]
    WrongMasterKey,
    #[error("a sealed value failed authentication: wrong row, wrong column or altered bytes")]
    Tampered,
    #[error("encryption, hashing or the system random source failed")]
    CryptoFailed,
    #[error("too many key checks are running at once")]
    VerifyBusy,
    #[error("the writer thread could not start or has stopped")]
    WriterStopped,
    #[error("the batch commit failed and nothing in it was written")]
    CommitFailed,
    #[error("a store already exists at the restore target; move it away first")]
    RestoreTargetExists,
    #[error("file operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the key reached its daily send cap")]
    SendCapReached { retry_after_secs: u64 },
    #[error("no such session")]
    NoSuchSession,
    #[error("stored json is unreadable: {0}")]
    Json(#[from] serde_json::Error),
    #[error("stored name is invalid: {0}")]
    Domain(#[from] DomainError),
    #[error("sqlite failure: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl From<Error> for StoreError {
    fn from(error: Error) -> Self {
        match error {
            Error::Sealed => StoreError::Sealed,
            other => StoreError::Failed(other.to_string()),
        }
    }
}
