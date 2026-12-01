use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{
    MediaDownloader, MediaIntake, MediaRef, MessageStore, OutboxQueue, ProtocolError, SignalState,
    Spool, SpoolId, StateOp,
};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::{FakeClock, FakeOutbox, FakeStats, fixture_me};
use fastwa_whatsapp::{DownloadSlots, Inbound, commit_inbound, commit_inbound_with};
use rusqlite::Connection;
use serde_json::Value;
use tokio::sync::Notify;
use whatsapp_rust::buffa::MessageField;
use whatsapp_rust::chrono::Utc;
use whatsapp_rust::prelude::{InboundMessage, MessageInfo, wa};
use whatsapp_rust::proto_helpers::MessageBuilderExt;
use whatsapp_rust::types::message::MessageSource;
use whatsapp_rust::{Jid, Server};

const PENDING: &str = "pending_inbound";
const SEPARATOR: char = '\u{1f}';
const NOW: u64 = 1_790_000_000_000;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

fn session() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn info_for(chat: Jid, id: &str) -> Arc<MessageInfo> {
    Arc::new(MessageInfo {
        id: id.to_owned(),
        source: MessageSource {
            chat: chat.clone(),
            sender: chat,
            ..Default::default()
        },
        timestamp: Utc::now(),
        ..Default::default()
    })
}

fn inbound(chat: Jid, id: &str) -> InboundMessage {
    InboundMessage::builder()
        .message(Arc::new(wa::Message::text("Pesanan siap")))
        .info(info_for(chat, id))
        .build()
}

fn image_inbound(chat: Jid, id: &str) -> InboundMessage {
    let image = wa::message::ImageMessage {
        direct_path: Some("/v/t/one".to_owned()),
        media_key: Some(vec![7; 32]),
        file_sha256: Some(vec![1; 32]),
        file_enc_sha256: Some(vec![2; 32]),
        mimetype: Some("image/jpeg".to_owned()),
        file_length: Some(10),
        ..Default::default()
    };
    InboundMessage::builder()
        .message(Arc::new(wa::Message {
            image_message: MessageField::some(image),
            ..Default::default()
        }))
        .info(info_for(chat, id))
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
    fastwa_tests::seed::sessions(&store, &["alpha"]).await;
    (dir, store)
}

fn gate(store: &Arc<Store>, stats: &Arc<FakeStats>) -> Inbound {
    Inbound {
        outbox: store.clone(),
        clock: Arc::new(FakeClock::new(NOW)),
        capacity: Arc::new(Capacity::new(stats.clone())),
        files: None,
        download_timeout: DOWNLOAD_TIMEOUT,
        downloads: DownloadSlots::default(),
    }
}

#[tokio::test]
async fn a_batch_commits_direct_events_and_clears_every_pending_row_together() {
    let (dir, store) = open().await;
    let batch = [
        inbound(Jid::new("status", Server::Broadcast), "3EB0000000000010"),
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
async fn a_group_text_commits_a_message_event_that_names_its_sender() {
    let (dir, store) = open().await;
    let mut group_info = (*info_for(Jid::group("120363000000000001"), "3EB0000000000012")).clone();
    group_info.source.sender = Jid::lid("202323578073217");
    group_info.source.is_group = true;
    let batch = [InboundMessage::builder()
        .message(Arc::new(wa::Message::text("approve 1a2b3c4d")))
        .info(Arc::new(group_info))
        .build()];
    let inbound = gate(&store, &Arc::default());

    commit_inbound(&inbound, &session(), &batch, Some(&fixture_me()))
        .await
        .unwrap();

    let heads = store.due(u64::MAX, 10).await.unwrap();
    assert_eq!(heads.len(), 1);
    let envelope: Value = serde_json::from_str(heads[0].event.body.expose()).unwrap();
    assert_eq!(envelope["event"], "message");
    assert_eq!(envelope["payload"]["from"], "120363000000000001@g.us");
    assert_eq!(envelope["payload"]["participant"], "202323578073217@lid");
    assert_eq!(envelope["payload"]["body"], "approve 1a2b3c4d");
    assert_eq!(queued_rows(&dir), 2);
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

struct GatedIntake {
    gate: Notify,
    started: AtomicUsize,
    url: Option<&'static str>,
}

impl GatedIntake {
    fn new(url: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            gate: Notify::new(),
            started: AtomicUsize::new(0),
            url,
        })
    }
}

#[async_trait]
impl MediaIntake for GatedIntake {
    async fn receive(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        mut media: MediaRef,
        _downloader: &dyn MediaDownloader,
    ) -> MediaRef {
        self.started.fetch_add(1, Ordering::SeqCst);
        self.gate.notified().await;
        media.url = self.url.map(str::to_owned);
        media
    }
}

struct IdleDownloader;

#[async_trait]
impl MediaDownloader for IdleDownloader {
    async fn download(
        &self,
        _media: &MediaRef,
        _spool: &Arc<dyn Spool>,
        _file: SpoolId,
    ) -> Result<(), ProtocolError> {
        Ok(())
    }
}

fn downloader() -> Arc<dyn MediaDownloader> {
    Arc::new(IdleDownloader)
}

fn gated(store: &Arc<Store>, intake: &Arc<GatedIntake>) -> Inbound {
    Inbound {
        files: Some(intake.clone()),
        ..gate(store, &Arc::default())
    }
}

async fn receive_image(store: &Arc<Store>, intake: &Arc<GatedIntake>, id: &str) {
    let batch = [image_inbound(Jid::pn("628000000001"), id)];
    commit_inbound_with(
        &gated(store, intake),
        &session(),
        &batch,
        None,
        Some(downloader()),
    )
    .await
    .unwrap();
}

async fn head_payload(store: &Store) -> Value {
    for _ in 0..200 {
        if let Some(entry) = store.due(NOW, 10).await.unwrap().first() {
            let envelope: Value = serde_json::from_str(entry.event.body.expose()).unwrap();
            return envelope["payload"].clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no event became due");
}

#[tokio::test]
async fn a_media_message_is_acknowledged_before_its_download_and_delivered_after() {
    let (dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));

    receive_image(&store, &intake, "3EB0000000000020").await;

    assert_eq!(queued_rows(&dir), 2);
    assert_eq!(store.due(NOW, 10).await.unwrap().len(), 0);
    let chat = ChatId::try_from("628000000001@c.us").unwrap();
    assert_eq!(store.recent(&session(), &chat, 10).await.unwrap().len(), 1);

    intake.gate.notify_one();
    let payload = head_payload(&store).await;

    assert_eq!(payload["hasMedia"], true);
    assert_eq!(
        payload["media"]["url"],
        "http://localhost:3000/api/v1/files/abc"
    );
}

#[tokio::test]
async fn a_failed_download_is_delivered_with_media_null() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(None);

    receive_image(&store, &intake, "3EB0000000000021").await;
    intake.gate.notify_one();
    let payload = head_payload(&store).await;

    assert_eq!(payload["hasMedia"], true);
    assert_eq!(payload["media"], Value::Null);
}

#[tokio::test]
async fn a_redelivered_batch_downloads_nothing_a_second_time() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));

    receive_image(&store, &intake, "3EB0000000000022").await;
    receive_image(&store, &intake, "3EB0000000000022").await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(intake.started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn events_held_when_the_worker_died_are_released_with_media_null_at_start() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    receive_image(&store, &intake, "3EB0000000000023").await;
    assert_eq!(store.due(NOW, 10).await.unwrap().len(), 0);

    assert_eq!(store.release_held(NOW, NOW).await.unwrap(), 2);
    let payload = head_payload(&store).await;
    intake.gate.notify_one();
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(payload["media"], Value::Null);
    assert_eq!(head_payload(&store).await["media"], Value::Null);
}

async fn receive_image_with(inbound: &Inbound, id: &str) {
    let batch = [image_inbound(Jid::pn("628000000001"), id)];
    commit_inbound_with(inbound, &session(), &batch, None, Some(downloader()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_download_that_outlasts_the_timeout_is_released_with_media_null() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    let inbound = Inbound {
        download_timeout: Duration::from_millis(100),
        ..gated(&store, &intake)
    };

    receive_image_with(&inbound, "3EB0000000000024").await;
    let payload = head_payload(&store).await;

    assert_eq!(payload["hasMedia"], true);
    assert_eq!(payload["media"], Value::Null);
}

struct PanickingIntake;

#[async_trait]
impl MediaIntake for PanickingIntake {
    async fn receive(
        &self,
        _session: &SessionName,
        _chat: &ChatId,
        _media: MediaRef,
        _downloader: &dyn MediaDownloader,
    ) -> MediaRef {
        panic!("the download blew up");
    }
}

#[tokio::test]
async fn a_download_that_panics_still_releases_the_held_rows() {
    let (_dir, store) = open().await;
    let inbound = Inbound {
        files: Some(Arc::new(PanickingIntake)),
        ..gate(&store, &Arc::default())
    };

    receive_image_with(&inbound, "3EB0000000000025").await;
    let payload = head_payload(&store).await;

    assert_eq!(payload["media"], Value::Null);
}

#[tokio::test]
async fn a_release_that_fails_is_tried_again() {
    let (_dir, store) = open().await;
    let outbox = Arc::new(FakeOutbox::default());
    outbox.fail_next_releases(3);
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    let inbound = Inbound {
        outbox: outbox.clone(),
        ..gated(&store, &intake)
    };

    receive_image_with(&inbound, "3EB0000000000026").await;
    intake.gate.notify_one();
    for _ in 0..300 {
        if outbox.released().len() == 2 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the held rows were never released: {:?}", outbox.released());
}

#[tokio::test]
async fn the_sweep_releases_only_rows_held_before_the_cutoff() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(None);
    receive_image(&store, &intake, "3EB0000000000027").await;
    assert_eq!(store.due(NOW + 5_000, 10).await.unwrap().len(), 0);

    assert_eq!(store.release_held(NOW + 5_000, NOW - 1).await.unwrap(), 0);
    assert_eq!(store.due(NOW + 5_000, 10).await.unwrap().len(), 0);

    assert_eq!(store.release_held(NOW + 5_000, NOW).await.unwrap(), 2);
    assert_eq!(store.due(NOW + 5_000, 10).await.unwrap().len(), 1);
}

async fn drain_ids(store: &Store) -> Vec<String> {
    let mut ids = Vec::new();
    while let Some(entry) = store.due(NOW, 10).await.unwrap().first() {
        let envelope: Value = serde_json::from_str(entry.event.body.expose()).unwrap();
        ids.push(envelope["payload"]["id"].as_str().unwrap().to_owned());
        store.delivered(entry.id, NOW).await.unwrap();
    }
    ids
}

#[tokio::test]
async fn a_held_media_message_keeps_its_place_between_plain_ones_of_the_same_chat() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    let chat = Jid::pn("628000000001");
    let batch = [
        inbound(chat.clone(), "3EB0000000000030"),
        image_inbound(chat.clone(), "3EB0000000000031"),
        inbound(chat, "3EB0000000000032"),
    ];
    commit_inbound_with(
        &gated(&store, &intake),
        &session(),
        &batch,
        None,
        Some(downloader()),
    )
    .await
    .unwrap();

    let before_download = drain_ids(&store).await;
    assert_eq!(before_download.len(), 2);
    assert!(
        before_download
            .iter()
            .all(|id| id.ends_with("3EB0000000000030"))
    );

    intake.gate.notify_one();
    head_payload(&store).await;
    let after_download = drain_ids(&store).await;
    let order: Vec<&str> = after_download
        .iter()
        .map(|id| id.rsplit('_').next().unwrap())
        .collect();
    assert_eq!(
        order,
        [
            "3EB0000000000031",
            "3EB0000000000031",
            "3EB0000000000032",
            "3EB0000000000032"
        ]
    );
}

#[tokio::test]
async fn inbound_media_downloads_run_at_a_bounded_concurrency_per_session() {
    let (_dir, store) = open().await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    let inbound = gated(&store, &intake);
    for number in 0..50 {
        receive_image_with(&inbound, &format!("3EB00000000001{number:02}")).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(
        intake.started.load(Ordering::SeqCst),
        fastwa_whatsapp::SESSION_DOWNLOADS
    );
    for _ in 0..300 {
        intake.gate.notify_waiters();
        if intake.started.load(Ordering::SeqCst) == 50 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the waiting downloads never ran: {}",
        intake.started.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn a_flood_of_media_in_one_session_does_not_hold_another_sessions_download() {
    let (_dir, store) = open().await;
    fastwa_tests::seed::sessions(&store, &["beta"]).await;
    let intake = GatedIntake::new(Some("http://localhost:3000/api/v1/files/abc"));
    let inbound = gated(&store, &intake);
    for number in 0..50 {
        receive_image_with(&inbound, &format!("3EB00000000001{number:02}")).await;
    }
    let batch = [image_inbound(Jid::pn("628000000002"), "3EB0000000000999")];
    commit_inbound_with(
        &inbound,
        &SessionName::try_from("beta").unwrap(),
        &batch,
        None,
        Some(downloader()),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(
        intake.started.load(Ordering::SeqCst),
        fastwa_whatsapp::SESSION_DOWNLOADS + 1
    );
}

#[tokio::test]
async fn a_batch_of_twenty_messages_commits_in_one_writer_job() {
    let (_dir, store) = open().await;
    let batch: Vec<InboundMessage> = (0..20)
        .map(|number| {
            inbound(
                Jid::pn("628000000001"),
                &format!("3EB00000000002{number:02}"),
            )
        })
        .collect();
    let before = store.commit_count();

    commit_inbound(&gate(&store, &Arc::default()), &session(), &batch, None)
        .await
        .unwrap();

    assert_eq!(store.commit_count() - before, 1);
    let chat = ChatId::try_from("628000000001@c.us").unwrap();
    assert_eq!(
        store.recent(&session(), &chat, 100).await.unwrap().len(),
        20
    );
}
