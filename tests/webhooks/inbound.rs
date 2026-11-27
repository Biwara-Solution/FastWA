use std::sync::Arc;

use fastwa_core::capacity::Capacity;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{MessageStore, Outbox, SignalState, StateOp};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::{FakeClock, FakeStats, fixture_me};
use fastwa_whatsapp::{Inbound, commit_inbound};
use rusqlite::Connection;
use whatsapp_rust::Jid;
use whatsapp_rust::chrono::Utc;
use whatsapp_rust::prelude::{InboundMessage, MessageInfo, wa};
use whatsapp_rust::proto_helpers::MessageBuilderExt;
use whatsapp_rust::types::message::MessageSource;

const PENDING: &str = "pending_inbound";
const SEPARATOR: char = '\u{1f}';

fn session() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn inbound(chat: Jid, id: &str) -> InboundMessage {
    InboundMessage::builder()
        .message(Arc::new(wa::Message::text("Pesanan siap")))
        .info(Arc::new(MessageInfo {
            id: id.to_owned(),
            source: MessageSource {
                chat: chat.clone(),
                sender: chat,
                ..Default::default()
            },
            timestamp: Utc::now(),
            ..Default::default()
        }))
        .build()
}

fn pending_key(message: &InboundMessage) -> String {
    let source = &message.info.source;
    format!(
        "{}{SEPARATOR}{}{SEPARATOR}{}",
        source.chat, source.sender, message.info.id
    )
}

fn queued_rows(dir: &tempfile::TempDir) -> i64 {
    Connection::open(dir.path().join("fastwa.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM outbox", [], |row| row.get(0))
        .unwrap()
}

async fn open() -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([9; 32])).await.unwrap();
    (dir, store)
}

fn gate(store: &Arc<Store>, stats: &Arc<FakeStats>) -> Inbound {
    Inbound {
        outbox: store.clone(),
        recent: store.clone(),
        clock: Arc::new(FakeClock::new(1_790_000_000_000)),
        capacity: Arc::new(Capacity::new(stats.clone())),
        files: None,
    }
}

#[tokio::test]
async fn a_batch_commits_direct_events_and_clears_every_pending_row_together() {
    let (dir, store) = open().await;
    let batch = [
        inbound(Jid::group("120363000000000001"), "3EB0000000000010"),
        inbound(Jid::pn("628000000001"), "3EB0000000000011"),
    ];
    let pending: Vec<StateOp> = batch
        .iter()
        .map(|message| StateOp::Put {
            kind: PENDING,
            key: pending_key(message),
            value: b"decrypted".to_vec(),
        })
        .collect();
    store.apply(&session(), pending).await.unwrap();
    let inbound = gate(&store, &Arc::default());

    commit_inbound(&inbound, &session(), &batch, None)
        .await
        .unwrap();

    let heads = store.due(u64::MAX, 10).await.unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].event.event, "message");
    assert_eq!(queued_rows(&dir), 2);
    for message in &batch {
        let kept = store
            .get(&session(), PENDING, &pending_key(message))
            .await
            .unwrap();
        assert_eq!(kept, None);
    }
}

#[tokio::test]
async fn a_replayed_batch_adds_no_second_row() {
    let (dir, store) = open().await;
    let batch = [inbound(Jid::pn("628000000001"), "3EB0000000000012")];
    let inbound = gate(&store, &Arc::default());

    for _ in 0..2 {
        commit_inbound(&inbound, &session(), &batch, None)
            .await
            .unwrap();
    }

    assert_eq!(queued_rows(&dir), 2);
}

#[tokio::test]
async fn a_committed_message_is_also_kept_for_the_recent_ids_route() {
    let (_dir, store) = open().await;
    let batch = [inbound(Jid::pn("628000000001"), "3EB0000000000013")];

    commit_inbound(&gate(&store, &Arc::default()), &session(), &batch, None)
        .await
        .unwrap();

    let chat = ChatId::try_from("628000000001@c.us").unwrap();
    let kept = store.recent(&session(), &chat, 10).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id.as_str(), "3EB0000000000013");
    assert!(!kept[0].from_me);
}

#[tokio::test]
async fn a_nearly_full_disk_refuses_the_batch_so_whatsapp_keeps_the_message() {
    let (dir, store) = open().await;
    let stats = Arc::new(FakeStats::default());
    let inbound_gate = gate(&store, &stats);
    let batch = [inbound(Jid::pn("628000000001"), "3EB0000000000014")];
    stats.set_disk(950, 1_000);
    inbound_gate.capacity.refresh().unwrap();

    let refused = commit_inbound(&inbound_gate, &session(), &batch, None).await;

    assert!(refused.is_err());
    assert_eq!(queued_rows(&dir), 0);

    stats.set_disk(900, 1_000);
    inbound_gate.capacity.refresh().unwrap();
    commit_inbound(&inbound_gate, &session(), &batch, None)
        .await
        .unwrap();
    assert_eq!(queued_rows(&dir), 2);
}

#[tokio::test]
async fn a_committed_message_carries_the_linked_identity() {
    let (_dir, store) = open().await;
    let batch = [inbound(Jid::pn("628000000002"), "3EB0000000000014")];
    let me = fixture_me();

    commit_inbound(
        &gate(&store, &Arc::default()),
        &session(),
        &batch,
        Some(&me),
    )
    .await
    .unwrap();

    let heads = store.due(u64::MAX, 10).await.unwrap();
    let envelope: serde_json::Value = serde_json::from_str(heads[0].event.body.expose()).unwrap();
    assert_eq!(envelope["me"]["id"], "628000000001@c.us");
    assert_eq!(envelope["me"]["pushName"], "Toko Contoh");
}
