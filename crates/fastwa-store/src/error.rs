#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database file failed its integrity check: {0}")]
    StoreCorrupt(String),
    #[error("database schema version {found} is newer than the {supported} this build supports")]
    SchemaTooNew { found: usize, supported: usize },
    #[error("sqlite failure: {0}")]
    Sqlite(#[from] rusqlite::Error),
}
