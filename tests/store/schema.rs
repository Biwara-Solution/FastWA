use std::path::Path;

use fastwa_store::Store;
use rusqlite::Connection;

fn fresh(dir: &tempfile::TempDir) -> (std::path::PathBuf, Connection) {
    let path = dir.path().join("fastwa.db");
    drop(Store::open(&path).unwrap());
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    (path, conn)
}

fn refused(conn: &Connection, sql: &str) -> String {
    conn.execute_batch(sql).unwrap_err().to_string()
}

#[test]
fn the_catalogues_are_checked_by_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let (_, conn) = fresh(&dir);
    conn.execute_batch(
        "INSERT INTO sessions (name, config, status) VALUES ('alpha', '{}', 'WORKING');",
    )
    .unwrap();
    assert!(
        refused(
            &conn,
            "INSERT INTO sessions (name, config, status) VALUES ('b', '{}', 'ASLEEP');"
        )
        .contains("sessions_status")
    );
    assert!(refused(&conn, "INSERT INTO sends (session, key_id, key, message_id, state, created_at_ms) VALUES ('alpha', 'k', 's', 'M', 'lost', 1);").contains("sends_state"));
    assert!(refused(&conn, "INSERT INTO sends (session, key_id, key, message_id, state, created_at_ms) VALUES ('alpha', 'k', 's', 'M', 'failed', 1);").contains("sends_code"));
    assert!(refused(&conn, "INSERT INTO sends (session, key_id, key, message_id, state, code, created_at_ms) VALUES ('alpha', 'k', 's', 'M', 'sent', 502, 1);").contains("sends_code"));
}

#[test]
fn a_row_cannot_name_a_session_that_does_not_exist() {
    let dir = tempfile::tempdir().unwrap();
    let (_, conn) = fresh(&dir);
    for sql in [
        "INSERT INTO signal_state (session, kind, key, value) VALUES ('ghost', 'k', 'k', x'01')",
        "INSERT INTO outbox (session, event, event_id, body, due_at_ms, enqueued_at_ms) VALUES ('ghost', 'e', 'i', x'01', 1, 1)",
        "INSERT INTO dead_letters (seq, session, event, event_id, body, attempts, enqueued_at_ms, dead_at_ms) VALUES (1, 'ghost', 'e', 'i', x'01', 1, 1, 1)",
        "INSERT INTO recent_messages (session, chat, id, from_me, at_ms) VALUES ('ghost', x'01', 'i', 0, 1)",
    ] {
        assert!(refused(&conn, sql).contains("FOREIGN KEY"), "{sql}");
    }
}

#[test]
fn every_time_column_says_its_unit() {
    let dir = tempfile::tempdir().unwrap();
    let (_, conn) = fresh(&dir);
    let names: Vec<(String, String)> = conn
        .prepare(
            "SELECT m.name, p.name FROM sqlite_schema m, pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%'",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(names.len() > 40);
    for (table, column) in names {
        let timed = column.ends_with("_at") || column.ends_with("_until") || column == "at";
        assert!(!timed, "{table}.{column} does not name its unit");
    }
}

#[test]
fn a_dead_letter_and_an_outbox_row_keep_the_last_failure() {
    let dir = tempfile::tempdir().unwrap();
    let (_, conn) = fresh(&dir);
    let columns = |table: &str| -> Vec<String> {
        conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    for table in ["outbox", "dead_letters"] {
        let names = columns(table);
        assert!(names.contains(&"last_status".to_owned()), "{table}");
        assert!(names.contains(&"last_failure".to_owned()), "{table}");
    }
    assert!(columns("dead_letters").contains(&"dead_at_ms".to_owned()));
    assert!(columns("sessions").contains(&"updated_at_ms".to_owned()));
    assert!(columns("api_keys").contains(&"created_at_ms".to_owned()));
}

#[test]
fn a_new_store_reclaims_freed_pages_and_uses_incremental_vacuum() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = fresh(&dir);
    let mode: i64 = conn
        .pragma_query_value(None, "auto_vacuum", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, 2);
    assert!(Path::new(&path).exists());
}
