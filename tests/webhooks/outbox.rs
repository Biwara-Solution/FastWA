use std::path::Path;
use std::process::Command;

use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{Outbox, OutboxEvent, OutboxQueue, Redacted, SignalState, StateOp};
use fastwa_store::{MasterKey, Store};
use rusqlite::Connection;

const CRASH_MODE: &str = "FASTWA_CRASH_MODE";
const CRASH_DIR: &str = "FASTWA_CRASH_DIR";
const PENDING: &str = "pending_inbound";
const SECRET_TEXT: &str = "hello from 628000000000";

fn session() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn chat(number: u8) -> ChatId {
    ChatId::try_from(format!("62800000000{number}@c.us")).unwrap()
}

fn event(chat_number: u8, key: &str) -> OutboxEvent {
    OutboxEvent {
        session: session(),
        chat: Some(chat(chat_number)),
        event: "message".to_owned(),
        key: key.to_owned(),
        body: Redacted::new(format!(r#"{{"id":"{key}","body":"{SECRET_TEXT}"}}"#)),
    }
}

fn put(key: &str, value: &[u8]) -> StateOp {
    StateOp::Put {
        kind: PENDING,
        key: key.to_owned(),
        value: value.to_vec(),
    }
}

fn delete(key: &str) -> StateOp {
    StateOp::Delete {
        kind: PENDING,
        key: key.to_owned(),
    }
}

async fn open(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    store.unseal(MasterKey::from_bytes([3; 32])).await.unwrap();
    let sessions: Vec<String> = (0..20).map(|number| format!("session{number}")).collect();
    let mut names: Vec<&str> = sessions.iter().map(String::as_str).collect();
    names.extend(["alpha", "beta"]);
    fastwa_tests::seed::sessions(&store, &names).await;
    store
}

async fn keys_due(store: &Store, per_session: usize) -> Vec<String> {
    store
        .due(u64::MAX, per_session)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.event.key)
        .collect()
}

fn run_crashing_child(dir: &Path, mode: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "outbox::crash_child", "--nocapture"])
        .env(CRASH_MODE, mode)
        .env(CRASH_DIR, dir)
        .status()
        .unwrap();
    assert!(!status.success(), "the child must die by abort");
}

#[tokio::test]
async fn crash_child() {
    let (Ok(mode), Ok(dir)) = (std::env::var(CRASH_MODE), std::env::var(CRASH_DIR)) else {
        return;
    };
    let store = open(&Path::new(&dir).join("fastwa.db")).await;
    let ops = vec![delete("old"), put("new", b"fresh")];
    let events = vec![event(1, "evt_crash")];
    if mode == "after" {
        store.commit(&session(), ops, events, 1_000).await.unwrap();
        std::process::abort();
    }
    let prepared = store
        .prepare_commit(&session(), &ops, events, 1_000)
        .unwrap();
    store
        .write::<(), _>(move |conn| {
            prepared.write(conn)?;
            std::process::abort()
        })
        .await
        .unwrap();
}

async fn seeded_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    store
        .apply(&session(), vec![put("old", b"stale")])
        .await
        .unwrap();
    dir
}

#[tokio::test]
async fn a_crash_after_the_commit_keeps_the_event_and_the_new_state() {
    let dir = seeded_dir().await;

    run_crashing_child(dir.path(), "after");

    let store = open(&dir.path().join("fastwa.db")).await;
    assert_eq!(keys_due(&store, 10).await, ["evt_crash"]);
    let kept = store.get(&session(), PENDING, "new").await.unwrap();
    assert_eq!(kept.as_deref(), Some(&b"fresh"[..]));
    assert_eq!(store.get(&session(), PENDING, "old").await.unwrap(), None);
}

#[tokio::test]
async fn a_crash_before_the_commit_leaves_neither_the_event_nor_the_new_state() {
    let dir = seeded_dir().await;

    run_crashing_child(dir.path(), "before");

    let store = open(&dir.path().join("fastwa.db")).await;
    assert_eq!(keys_due(&store, 10).await.len(), 0);
    assert_eq!(store.get(&session(), PENDING, "new").await.unwrap(), None);
    let kept = store.get(&session(), PENDING, "old").await.unwrap();
    assert_eq!(kept.as_deref(), Some(&b"stale"[..]));
}

#[tokio::test]
async fn the_same_event_committed_twice_is_one_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;

    for _ in 0..2 {
        store
            .commit(&session(), Vec::new(), vec![event(1, "evt_once")], 1_000)
            .await
            .unwrap();
    }

    assert_eq!(keys_due(&store, 10).await, ["evt_once"]);
}

#[tokio::test]
async fn a_chat_serves_its_oldest_row_first_and_waits_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    let events = vec![
        event(1, "evt_a1"),
        event(2, "evt_b1"),
        event(1, "evt_a2"),
        event(1, "evt_a3"),
    ];
    store
        .commit(&session(), Vec::new(), events, 1_000)
        .await
        .unwrap();

    assert_eq!(keys_due(&store, 10).await, ["evt_a1", "evt_b1"]);

    store.retry_at(1, 9_000).await.unwrap();
    assert_eq!(store.due(2_000, 10).await.unwrap().len(), 1);
    assert_eq!(keys_due(&store, 10).await, ["evt_a1", "evt_b1"]);

    store.delivered(1, 3_000).await.unwrap();
    assert_eq!(keys_due(&store, 10).await, ["evt_b1", "evt_a2"]);

    store.dead_letter(3).await.unwrap();
    assert_eq!(keys_due(&store, 10).await, ["evt_b1", "evt_a3"]);
}

#[tokio::test]
async fn one_session_cannot_fill_the_due_list() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    let mut events: Vec<OutboxEvent> = (1..=6)
        .map(|number| event(number, &format!("evt_flood{number}")))
        .collect();
    let mut other = event(1, "evt_other");
    other.session = SessionName::try_from("beta").unwrap();
    events.push(other);
    store
        .commit(&session(), Vec::new(), events, 1_000)
        .await
        .unwrap();

    let keys = keys_due(&store, 2).await;

    assert_eq!(keys, ["evt_flood1", "evt_flood2", "evt_other"]);
}

#[tokio::test]
async fn bodies_are_sealed_on_disk_and_blank_after_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    store
        .commit(&session(), Vec::new(), vec![event(1, "evt_sealed")], 1_000)
        .await
        .unwrap();
    let raw = Connection::open(&path).unwrap();
    let stored = |raw: &Connection| -> Vec<u8> {
        raw.query_row("SELECT body FROM outbox", [], |row| row.get(0))
            .unwrap()
    };

    let sealed = stored(&raw);
    assert!(sealed.len() > SECRET_TEXT.len());
    assert!(
        !sealed
            .windows(SECRET_TEXT.len())
            .any(|window| window == SECRET_TEXT.as_bytes())
    );
    let entries = store.due(u64::MAX, 10).await.unwrap();
    assert!(entries[0].event.body.expose().contains(SECRET_TEXT));

    store.delivered(entries[0].id, 2_000).await.unwrap();
    assert_eq!(stored(&raw).len(), 0);
}

#[tokio::test]
async fn chat_ids_are_hashed_in_the_outbox_and_the_dead_letters() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fastwa.db");
    let store = open(&path).await;
    let events = vec![event(1, "evt_a"), event(1, "evt_b"), event(2, "evt_c")];
    store
        .commit(&session(), Vec::new(), events, 1_000)
        .await
        .unwrap();
    let entries = store.due(u64::MAX, 10).await.unwrap();
    store.dead_letter(entries[1].id).await.unwrap();

    let raw = Connection::open(&path).unwrap();
    for table in ["outbox", "dead_letters"] {
        let mut statement = raw.prepare(&format!("SELECT chat FROM {table}")).unwrap();
        let chats: Vec<Vec<u8>> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(!chats.is_empty(), "{table}");
        for chat in chats {
            assert!(
                !chat
                    .windows(12)
                    .any(|window| window == b"628000000001" || window == b"628000000002"),
                "{table}"
            );
        }
    }
    assert_eq!(keys_due(&store, 10).await, ["evt_a"]);
}

#[tokio::test]
async fn compaction_drops_delivered_rows_before_pending_ones() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    let events = (1..=4)
        .map(|number| event(number, &format!("evt_c{number}")))
        .collect();
    store
        .commit(&session(), Vec::new(), events, 1_000)
        .await
        .unwrap();
    store.delivered(1, 2_000).await.unwrap();
    store.delivered(2, 3_000).await.unwrap();

    assert_eq!(store.compact(2_500, u64::MAX).await.unwrap(), 1);
    assert_eq!(keys_due(&store, 10).await, ["evt_c3", "evt_c4"]);
    assert_eq!(store.compact(0, 0).await.unwrap(), 1);
    assert_eq!(keys_due(&store, 10).await, ["evt_c3", "evt_c4"]);
}

#[tokio::test]
async fn a_poll_returns_no_more_rows_than_the_free_permits_and_skips_rows_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    for session_number in 0..20 {
        let name = SessionName::try_from(format!("session{session_number}")).unwrap();
        let events: Vec<OutboxEvent> = (0..10)
            .map(|chat| {
                let mut one = event(chat + 1, &format!("evt_{session_number}_{chat}"));
                one.session = name.clone();
                one
            })
            .collect();
        store
            .commit(&name, Vec::new(), events, 1_000)
            .await
            .unwrap();
    }

    let first = store.due_for(u64::MAX, 32, 32, &[]).await.unwrap();
    let in_flight: Vec<u64> = first.iter().map(|entry| entry.id).collect();
    let second = store.due_for(u64::MAX, 32, 32, &in_flight).await.unwrap();
    let few = store.due_for(u64::MAX, 32, 3, &[]).await.unwrap();

    assert_eq!(first.len(), 32);
    assert_eq!(second.len(), 32);
    assert!(second.iter().all(|entry| !in_flight.contains(&entry.id)));
    assert_eq!(few.len(), 3);
    let sessions: std::collections::BTreeSet<_> = few
        .iter()
        .map(|entry| entry.event.session.as_str().to_owned())
        .collect();
    assert_eq!(sessions.len(), 3);
}

async fn script<T: Outbox + OutboxQueue>(outbox: &T) -> Vec<Vec<String>> {
    let keys = |entries: Vec<fastwa_core::port::OutboxEntry>| -> Vec<String> {
        entries.into_iter().map(|entry| entry.event.key).collect()
    };
    let mut seen = Vec::new();
    let held = (event(1, "evt_held"), true);
    let behind = (event(1, "evt_behind"), false);
    let other = (event(2, "evt_other"), false);
    let first = outbox
        .commit_held(
            &session(),
            Vec::new(),
            vec![held.clone(), behind, other],
            Vec::new(),
            1_000,
        )
        .await
        .unwrap();
    seen.push(first);
    seen.push(
        outbox
            .commit_held(&session(), Vec::new(), vec![held], Vec::new(), 1_000)
            .await
            .unwrap(),
    );
    seen.push(keys(outbox.due(u64::MAX, 10).await.unwrap()));
    outbox
        .release(
            &session(),
            "evt_held",
            Redacted::new("{}".to_owned()),
            2_000,
        )
        .await
        .unwrap();
    seen.push(keys(outbox.due(u64::MAX, 10).await.unwrap()));
    seen
}

#[tokio::test]
async fn the_fake_outbox_answers_a_script_as_the_real_one_does() {
    use fastwa_core::port::SessionStore as _;
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("fastwa.db")).await;
    store
        .put(&fastwa_core::port::SessionRecord {
            name: session(),
            status: fastwa_core::domain::SessionStatus::Working,
            config: "{}".to_owned(),
        })
        .await
        .unwrap();
    let fake = fastwa_tests::fakes::FakeOutbox::default();

    let real_answers = script(&store).await;
    let fake_answers = script(&fake).await;

    assert_eq!(real_answers, fake_answers);
    assert_eq!(real_answers[1], Vec::<String>::new());
    assert_eq!(real_answers[2], ["evt_other"]);
}
