use std::path::Path;

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::Error;

const MIGRATIONS: [&str; 16] = [
    include_str!("../migrations/0001_meta.sql"),
    include_str!("../migrations/0002_sessions_and_keys.sql"),
    include_str!("../migrations/0003_signal_state.sql"),
    include_str!("../migrations/0004_outbox.sql"),
    include_str!("../migrations/0005_sends.sql"),
    include_str!("../migrations/0006_recent_messages.sql"),
    include_str!("../migrations/0007_recent_chat_hash.sql"),
    include_str!("../migrations/0008_audit.sql"),
    include_str!("../migrations/0009_key_limits.sql"),
    include_str!("../migrations/0010_key_mac.sql"),
    include_str!("../migrations/0011_chat_hash.sql"),
    include_str!("../migrations/0012_inbound_files.sql"),
    include_str!("../migrations/0013_session_identity.sql"),
    include_str!("../migrations/0014_sends_by_key.sql"),
    include_str!("../migrations/0015_pending_inbound_stamp.sql"),
    include_str!("../migrations/0016_hot_path_indexes.sql"),
];

pub const SCHEMA_VERSION: usize = MIGRATIONS.len();

pub(crate) fn classify(error: rusqlite::Error) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(failure, _)
            if matches!(
                failure.code,
                ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt
            ) =>
        {
            Error::StoreCorrupt(error.to_string())
        }
        _ => Error::Sqlite(error),
    }
}

pub fn open(path: &Path) -> Result<Connection, Error> {
    let mut conn = Connection::open(path).map_err(classify)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
        .map_err(classify)?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    let verdict: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(classify)?;
    if verdict != "ok" {
        return Err(Error::StoreCorrupt(verdict));
    }
    migrate(&mut conn)?;
    Ok(conn)
}

pub fn schema_version(conn: &Connection) -> Result<usize, Error> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    usize::try_from(found).map_err(|_| Error::StoreCorrupt(format!("schema version {found}")))
}

fn migrate(conn: &mut Connection) -> Result<(), Error> {
    let applied = schema_version(conn)?;
    if applied > SCHEMA_VERSION {
        return Err(Error::SchemaTooNew {
            found: applied,
            supported: SCHEMA_VERSION,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(index + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
    }
    Ok(())
}

pub fn open_reader(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(conn)
}
