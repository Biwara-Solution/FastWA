use std::sync::Arc;

use fastwa_core::domain::SessionName;
use fastwa_core::port::{Outbox, SignalState, StateOp};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::FakeClock;
use fastwa_whatsapp::commit_inbound;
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

async fn open() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    store.unseal(MasterKey::from_bytes([9; 32])).await.unwrap();
    (dir, store)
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
    let clock = FakeClock::new(1_790_000_000_000);

    commit_inbound(&store, &clock, &session(), &batch)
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
    let clock = FakeClock::new(1_790_000_000_000);

    for _ in 0..2 {
        commit_inbound(&store, &clock, &session(), &batch)
            .await
            .unwrap();
    }

    assert_eq!(queued_rows(&dir), 2);
}
