use std::fs;
use std::path::{Path, PathBuf};

use fastwa_core::events::hex;
use fastwa_store::{SCHEMA_VERSION, Store};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const SHIPPED: usize = 16;
const PINNED: [&str; SHIPPED] = [
    "cfacc2b60cadce9b81a108faf92b6d4f6d3cc82996028c29e402de3f69193621",
    "56610ceef03ef92091d8c4bedfea1b69b5cb3bee2dd5899c4732590a13cbc902",
    "80637e01e73886e4a0a09870b0db6832649bcf49f2f360ac6d3600ccf9ef5d0a",
    "cae91026661b31bbd913703d964ba1ff53dc1a93cc7c328855a88fb7dcbd69ba",
    "bd3ce9a3c7e07d6a42530c9637c853d2b32f28e3ac3e8189e96baa897c4987a8",
    "38be7a128e223e425acfbec777483be27814bae52bd8ea325aa0127661e14d1f",
    "54f1867103c4b54c160ef9507fd38643d4a25babff2832a2c3c87fd47b2e4772",
    "3da45aa495e89da8f8a8ab98be0c99321d5e5557955aa4e69e24bc306bf51bc0",
    "161813d3e1287ec9ebf880be05f7c9a7f362657cfc7918b4177e7292d820a3d1",
    "9531b4254e3533bc3839a4535cd3a5e1bdbc1366b8121d019ad4c1d671d68c0f",
    "dae01cc039201440e377159582aa81b7f2919b6411bdb3039973e57c4de3ec13",
    "6da66613b658e887350f8e91e444207dbdac23684d7d4031569a74f3a4fed4c9",
    "f6236f555d53f4c47f08869369606da8f3e46ae144e6714ba4d4d2e72d164353",
    "93a5555864e15d875b10482e1261f6492d3ff232a1fafef4cb9283f8600c723b",
    "0dfa9f4ed47c5a6f10d1f68f6e77325289ebf92bb805f751285203c597af92b1",
    "93337574010697844384a5c5d9911a22865045a63855dc7c83bd0a52834e13de",
];

fn migration_files() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/fastwa-store/migrations");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
        .collect();
    files.sort();
    files
}

#[test]
fn the_migration_files_are_the_schema_version_in_order() {
    let files = migration_files();
    assert_eq!(files.len(), SCHEMA_VERSION);
    for (index, file) in files.iter().enumerate() {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(&format!("{:04}_", index + 1)), "{name}");
    }
}

#[test]
fn a_shipped_migration_never_changes() {
    let files = migration_files();
    for (index, pinned) in PINNED.iter().enumerate() {
        let text = fs::read_to_string(&files[index]).unwrap().replace('\r', "");
        let digest = hex(&Sha256::digest(text.as_bytes()));
        assert_eq!(&digest, pinned, "{}", files[index].display());
    }
}

fn database_at(version: usize, path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    for file in &migration_files()[..version] {
        conn.execute_batch(&fs::read_to_string(file).unwrap())
            .unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(version).unwrap())
        .unwrap();
    conn
}

const SEED_AT_SHIPPED: &str = "
INSERT INTO sessions (name, config, status, proxy, webhook_url, webhook_hmac_key, me, reason)
VALUES ('alpha', '{}', 'WORKING', x'01', 'https://hooks.test/a', x'02', x'03', NULL),
       ('beta', '{}', 'STOPPED', NULL, NULL, NULL, NULL, x'04');
INSERT INTO api_keys (id, salt, hash, scopes, sessions, recipients, daily_send_cap)
VALUES ('admin', x'', x'05', '[\"*\"]', '[\"alpha\"]', '[]', NULL),
       ('scoped', x'06', x'07', '[\"messages:send\"]', '[\"alpha\",\"beta\"]', '[\"628000000001@c.us\"]', 50);
INSERT INTO key_sends (key_id, day, sent) VALUES ('scoped', 20000, 3);
INSERT INTO signal_state (session, kind, key, value)
VALUES ('alpha', 'session', 'a@s', x'0a'), ('alpha', 'identity', 'b@s', x'0b'), ('beta', 'session', 'c@s', x'0c');
INSERT INTO outbox (session, chat, event, event_id, body, attempts, due_at, enqueued_at, delivered_at)
VALUES ('alpha', x'11', 'message', 'e1', x'aa', 0, 100, 100, NULL),
       ('alpha', x'11', 'message', 'e2', x'bb', 2, 9223372036854775807, 101, NULL),
       ('beta', x'12', 'message.ack', 'e3', x'', 0, 100, 100, 200);
INSERT INTO dead_letters (seq, session, chat, event, event_id, body, attempts, enqueued_at)
VALUES (50, 'alpha', x'11', 'message', 'dead1', x'cc', 9, 90);
INSERT INTO sends (key_id, session, key, message_id, state, code, created_at, request)
VALUES ('scoped', 'alpha', 'k1', 'M1', 'sent', NULL, 1000, NULL),
       ('scoped', 'alpha', 'k2', 'M2', 'failed', 422, 1001, NULL),
       ('scoped', 'beta', 'k3', 'M3', 'pending', NULL, 1002, x'dd');
INSERT INTO recent_messages (session, chat, id, from_me, at)
VALUES ('alpha', x'11', 'R1', 0, 500), ('alpha', x'11', 'R2', 1, 501);
INSERT INTO inbound_files (token_hash, session, chat_hash, spool_id, sealed_key, mimetype, length, expires_at)
VALUES (x'ee', 'alpha', x'11', 7, x'ff', 'image/jpeg', 10, 99999);
INSERT INTO audit (at, key_id, action, subject) VALUES (1, 'admin', 'keys.create', 'scoped');
";

const FACTS: [&str; 11] = [
    "SELECT name || status FROM sessions ORDER BY name",
    "SELECT id FROM api_keys ORDER BY id",
    "SELECT key_id || day || sent FROM key_sends ORDER BY key_id",
    "SELECT session || kind || key || hex(value) FROM signal_state ORDER BY 1",
    "SELECT seq || session || event_id || hex(body) FROM outbox ORDER BY seq",
    "SELECT seq || session || event_id || hex(body) FROM dead_letters ORDER BY seq",
    "SELECT session || key_id || key || message_id || state || hex(COALESCE(request, x'')) FROM sends ORDER BY 1",
    "SELECT session || id || from_me FROM recent_messages ORDER BY 1",
    "SELECT hex(token_hash) || session || mimetype FROM inbound_files",
    "SELECT key_id || action || subject FROM audit ORDER BY id",
    "SELECT key FROM meta WHERE key NOT LIKE 'recent_expanded%' ORDER BY key",
];

fn facts(conn: &Connection) -> Vec<Vec<String>> {
    FACTS
        .iter()
        .map(|sql| {
            conn.prepare(sql)
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        })
        .collect()
}

#[test]
fn a_populated_store_at_the_previous_release_upgrades_and_keeps_every_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let before = {
        let conn = database_at(SHIPPED, &path);
        conn.execute_batch(SEED_AT_SHIPPED).unwrap();
        facts(&conn)
    };
    assert!(before.iter().all(|rows| !rows.is_empty()));

    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    drop(store);

    let after = facts(&Connection::open(&path).unwrap());
    assert_eq!(after, before);
}

#[test]
fn a_store_that_is_already_current_opens_again_without_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    drop(Store::open(&path).unwrap());
    let before = facts(&Connection::open(&path).unwrap());
    drop(Store::open(&path).unwrap());
    assert_eq!(facts(&Connection::open(&path).unwrap()), before);
}

#[tokio::test]
async fn recent_ids_are_written_to_both_tables_until_the_new_one_has_held_seven_days() {
    use fastwa_core::domain::{ChatId, MessageId, SessionName};
    use fastwa_core::port::{MessageStore, RecentMessage};
    use fastwa_store::MasterKey;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    database_at(SHIPPED, &path)
        .execute_batch(
            "INSERT INTO sessions (name, config, status) VALUES ('alpha', '{}', 'WORKING');              INSERT INTO recent_messages (session, chat, id, from_me, at)              VALUES ('alpha', x'11', 'R1', 0, 500), ('alpha', x'11', 'R2', 1, 501);",
        )
        .unwrap();
    let store = Store::open(&path).unwrap();
    store.unseal(MasterKey::from_bytes([5; 32])).await.unwrap();
    let session = SessionName::try_from("alpha").unwrap();
    let chat = ChatId::try_from("628000000001@c.us").unwrap();
    let message = RecentMessage {
        id: MessageId::try_from("3EB0000000000001").unwrap(),
        from_me: false,
        at_secs: 2_000_000_000,
    };

    store.record(&session, &chat, &message).await.unwrap();

    let conn = Connection::open(&path).unwrap();
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    assert_eq!(count("recent_messages"), 3);
    assert_eq!(count("recent_messages_v2"), 1);
    assert_eq!(
        store.recent(&session, &chat, 5).await.unwrap(),
        vec![message.clone()]
    );

    conn.execute(
        "UPDATE meta SET value = CAST('1' AS BLOB) WHERE key = 'recent_expanded_at_ms'",
        [],
    )
    .unwrap();
    store.sweep(1).await.unwrap();

    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('recent_messages')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(columns.contains(&"at_ms".to_owned()));
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'recent_messages_v2'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
    assert_eq!(
        store.recent(&session, &chat, 5).await.unwrap(),
        vec![message]
    );
}

#[test]
fn the_migration_drops_pending_inbound_rows_and_keeps_the_rest_of_the_signal_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    database_at(14, &path)
        .execute_batch(
            "INSERT INTO sessions (name, config, status) VALUES ('alpha', '{}', 'WORKING');              INSERT INTO signal_state (session, kind, key, value) VALUES              ('alpha', 'pending_inbound', 'c@s', x'01'), ('alpha', 'sent_message', 'c@s', x'02');",
        )
        .unwrap();

    drop(Store::open(&path).unwrap());

    let kinds: Vec<String> = Connection::open(&path)
        .unwrap()
        .prepare("SELECT kind FROM signal_state ORDER BY kind")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(kinds, ["sent_message"]);
}

#[test]
fn the_migrations_array_lists_every_file_once_in_order() {
    let source = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/fastwa-store/src/db.rs"),
    )
    .unwrap();
    let listed: Vec<String> = source
        .lines()
        .filter_map(|line| line.split("migrations/").nth(1))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect();
    let files: Vec<String> = migration_files()
        .iter()
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(listed, files);
}

#[tokio::test]
async fn deleting_a_session_during_the_expand_window_clears_the_old_recent_table_too() {
    use fastwa_core::domain::SessionName;
    use fastwa_core::port::SessionStore;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    database_at(SHIPPED, &path)
        .execute_batch(
            "INSERT INTO sessions (name, config, status) VALUES ('alpha', '{}', 'WORKING'); \
             INSERT INTO recent_messages (session, chat, id, from_me, at) \
             VALUES ('alpha', x'11', 'R1', 0, 500);",
        )
        .unwrap();
    let store = Store::open(&path).unwrap();

    SessionStore::delete(&store, &SessionName::try_from("alpha").unwrap())
        .await
        .unwrap();

    let left: i64 = Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM recent_messages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}
