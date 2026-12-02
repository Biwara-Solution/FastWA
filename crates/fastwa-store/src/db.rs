use std::path::Path;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};

const AUTO_VACUUM_INCREMENTAL: i64 = 2;

use crate::{Error, recent};

const MIGRATIONS: [&str; 26] = [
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
    include_str!("../migrations/0016_directory.sql"),
    include_str!("../migrations/0017_hot_path_indexes.sql"),
    include_str!("../migrations/0018_session_orphans.sql"),
    include_str!("../migrations/0019_small_tables.sql"),
    include_str!("../migrations/0020_signal_state_key.sql"),
    include_str!("../migrations/0021_sends_checks.sql"),
    include_str!("../migrations/0022_outbox_held_and_units.sql"),
    include_str!("../migrations/0023_recent_messages_expand.sql"),
    include_str!("../migrations/0024_inbound_files_key.sql"),
    include_str!("../migrations/0025_chats_time_unit.sql"),
    include_str!("../migrations/0026_key_session_prefix.sql"),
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
    let fresh = conn
        .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(classify)?
        == 0;
    if fresh {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    }
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
        .map_err(classify)?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    let verdict: String = conn
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(classify)?;
    if verdict != "ok" {
        return Err(Error::StoreCorrupt(verdict));
    }
    migrate(&mut conn)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    recent::contract_if_empty(&conn)?;
    shrink_to_incremental(&conn)?;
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
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        let broken: Option<String> = tx
            .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
            .optional()?;
        if let Some(table) = broken {
            return Err(Error::StoreCorrupt(format!(
                "migration {} left a row in {table} with no parent",
                index + 1
            )));
        }
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(index + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
    }
    Ok(())
}

fn shrink_to_incremental(conn: &Connection) -> Result<(), Error> {
    let mode: i64 = conn.pragma_query_value(None, "auto_vacuum", |row| row.get(0))?;
    if mode != AUTO_VACUUM_INCREMENTAL {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.execute_batch("VACUUM")?;
    }
    Ok(())
}

pub fn open_reader(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}
