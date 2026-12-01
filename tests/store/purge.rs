use std::path::Path;

use fastwa_core::domain::{ChatId, SessionName, SessionStatus};
use fastwa_core::port::{
    Outbox, OutboxEvent, Redacted, SessionRecord, SessionStore, SignalState, StateOp,
};
use fastwa_store::{MasterKey, NewKey, Store};
use rusqlite::Connection;

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

async fn open(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([6; 32])).await.unwrap();
    store
}

async fn register(store: &Store, session: &str) {
    store
        .put(&SessionRecord {
            name: name(session),
            status: SessionStatus::Working,
            config: "{}".to_owned(),
        })
        .await
        .unwrap();
}

async fn fill(store: &Store, path: &Path, session: &str) {
    let who = name(session);
    store
        .apply(
            &who,
            vec![StateOp::Put {
                kind: "session",
                key: "a@s".to_owned(),
                value: b"one".to_vec(),
            }],
        )
        .await
        .unwrap();
    let event = OutboxEvent {
        session: who.clone(),
        chat: Some(ChatId::try_from("628000000001@c.us").unwrap()),
        event: "message".to_owned(),
        key: format!("evt_{session}"),
        body: Redacted::new("{}".to_owned()),
    };
    Outbox::commit(store, &who, Vec::new(), vec![event], 1_000)
        .await
        .unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO dead_letters (seq, session, chat, event, event_id, body, attempts, enqueued_at_ms, dead_at_ms) \
         VALUES ({seq}, '{session}', NULL, 'message', 'dead', x'aa', 1, 1, 1); \
         INSERT INTO sends (session, key_id, key, message_id, state, created_at_ms) \
         VALUES ('{session}', 'k', 's', 'M1', 'sent', 1); \
         INSERT INTO recent_messages (session, chat, id, from_me, at_ms) VALUES ('{session}', x'01', 'R1', 0, 1); \
         INSERT INTO inbound_files (token_hash, session, chat_hash, spool_id, sealed_key, mimetype, length, expires_at_ms) \
         VALUES (x'{n}', '{session}', x'01', 7, x'ff', 'image/jpeg', 1, 99999); \
         INSERT INTO meta (key, value) VALUES ('export_hold:{session}', x'01');          INSERT INTO chats (session, chat, chat_sealed) VALUES ('{session}', x'01', x'02');          INSERT INTO contacts (session, contact, contact_sealed) VALUES ('{session}', x'01', x'02');          INSERT INTO labels (session, id, name_sealed, color) VALUES ('{session}', '1', x'02', 0);          INSERT INTO chat_labels (session, chat, chat_sealed, label) VALUES ('{session}', x'01', x'02', '1');",
        n = if session == "alpha" { "aa" } else { "bb" },
        seq = if session == "alpha" { 9001 } else { 9002 }
    ))
    .unwrap();
}

fn tables_with_a_session_column(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|table| {
            conn.prepare(&format!(
                "SELECT 1 FROM pragma_table_info('{table}') WHERE name = 'session'"
            ))
            .unwrap()
            .exists([])
            .unwrap()
        })
        .collect()
}

#[tokio::test]
async fn deleting_a_session_leaves_no_row_of_it_in_any_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    for session in ["alpha", "beta"] {
        register(&store, session).await;
        fill(&store, &path, session).await;
    }
    let (key, _) = store
        .create_api_key(NewKey {
            scopes: vec!["sessions:read".to_owned()],
            sessions: vec![name("alpha"), name("beta")],
            ..NewKey::default()
        })
        .await
        .unwrap();

    SessionStore::delete(&store, &name("alpha")).await.unwrap();

    let conn = Connection::open(&path).unwrap();
    let tables = tables_with_a_session_column(&conn);
    assert!(tables.len() >= 7, "{tables:?}");
    for table in tables {
        let left: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE session = 'alpha'"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "{table}");
        let beta: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE session = 'beta'"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            beta > 0 || table == "api_key_sessions",
            "{table} lost beta's rows"
        );
    }
    let held: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key = 'export_hold:alpha'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(held, 0);
    let keys = store.list_api_keys().await.unwrap();
    let after = keys
        .iter()
        .find(|candidate| candidate.id == key.id)
        .unwrap();
    assert_eq!(after.sessions, vec![name("beta")]);
    assert_eq!(
        store.outbox_stats().pending,
        1,
        "only beta's event is still pending"
    );
    assert_eq!(
        SignalState::get(&store, &name("alpha"), "session", "a@s")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_session_created_again_under_the_name_starts_with_nothing_of_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    register(&store, "alpha").await;
    fill(&store, &path, "alpha").await;
    let (key, _) = store
        .create_api_key(NewKey {
            scopes: vec!["sessions:read".to_owned()],
            sessions: vec![name("alpha")],
            ..NewKey::default()
        })
        .await
        .unwrap();
    SessionStore::delete(&store, &name("alpha")).await.unwrap();

    register(&store, "alpha").await;

    let keys = store.list_api_keys().await.unwrap();
    let reborn = keys
        .iter()
        .find(|candidate| candidate.id == key.id)
        .unwrap();
    assert_eq!(reborn.sessions.len(), 0);
}
