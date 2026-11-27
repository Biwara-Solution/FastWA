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
    #[error("encryption or the system random source failed")]
    CryptoFailed,
    #[error("the writer thread could not start or has stopped")]
    WriterStopped,
    #[error("the batch commit failed and nothing in it was written")]
    CommitFailed,
    #[error("sqlite failure: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
