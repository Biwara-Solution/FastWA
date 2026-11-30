use std::fs;
use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::messages::{MessageError, Messages, bare_id};
use fastwa_core::port::{
    Idempotency, ProtocolError, Redacted, Reservation, SendKey, SendRecord, SendState,
};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::{Call, FakeClock, FakeProtocol};

const TEXT: &str = "pesanan 628000000000 sudah dikirim";
const DAY: Duration = Duration::from_hours(24);
const KEY_ID: &str = "worker-a";

struct Fixture {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    protocol: Arc<FakeProtocol>,
    clock: Arc<FakeClock>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
        store.unseal(MasterKey::from_bytes([3; 32])).await.unwrap();
        fastwa_tests::seed::sessions(&store, &["alpha", "beta"]).await;
        Self {
            dir,
            store,
            protocol: Arc::new(FakeProtocol::new(Vec::new())),
            clock: Arc::new(FakeClock::new(0)),
        }
    }

    fn messages(&self, resend_pending: bool) -> Messages {
        Messages::new(
            self.protocol.clone(),
            self.store.clone(),
            self.store.clone(),
            self.clock.clone(),
            resend_pending,
        )
    }

    fn sends(&self) -> Vec<Call> {
        self.protocol
            .calls()
            .into_iter()
            .filter(|call| matches!(call, Call::SendText { .. }))
            .collect()
    }

    fn database_bytes(&self) -> Vec<u8> {
        ["fastwa.db", "fastwa.db-wal"]
            .iter()
            .filter_map(|name| fs::read(self.dir.path().join(name)).ok())
            .flatten()
            .collect()
    }
}

fn session() -> SessionName {
    SessionName::try_from("alpha").unwrap()
}

fn send_key(key: &str) -> SendKey {
    SendKey {
        key_id: KEY_ID.to_owned(),
        session: session(),
        key: key.to_owned(),
    }
}

fn chat() -> ChatId {
    ChatId::try_from("628000000000@c.us").unwrap()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

async fn leave_pending(fixture: &Fixture, key: &str, with_request: bool) -> MessageId {
    let id = MessageId::try_from("true_628000000000@c.us_3EB0AAAAAAAAAAAAAAAAAA").unwrap();
    let request = Redacted::new(format!("alpha\n628000000000@c.us\n{TEXT}"));
    let reservation = fixture
        .store
        .begin(&send_key(key), &id, with_request.then_some(&request), 0)
        .await
        .unwrap();
    assert_eq!(reservation, Reservation::Fresh);
    id
}

async fn record(fixture: &Fixture, key: &str) -> SendRecord {
    fixture.store.get(KEY_ID, key).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_repeated_key_sends_once_and_returns_the_same_message() {
    let fixture = Fixture::new().await;
    let messages = fixture.messages(false);
    let first = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-1:1"))
        .await
        .unwrap();
    let again = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-1:1"))
        .await
        .unwrap();
    assert_eq!(first, again);
    let calls = fixture.sends();
    assert_eq!(calls.len(), 1);
    let Call::SendText { id, .. } = &calls[0] else {
        panic!("not a send");
    };
    assert_eq!(*id, bare_id(&first.id));
    assert_eq!(record(&fixture, "order-1:1").await.state, SendState::Sent);
}

#[tokio::test]
async fn different_keys_send_different_messages() {
    let fixture = Fixture::new().await;
    let messages = fixture.messages(false);
    let one = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-1:1"))
        .await
        .unwrap();
    let two = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-1:2"))
        .await
        .unwrap();
    assert_ne!(one.id, two.id);
    assert_eq!(fixture.sends().len(), 2);
}

#[tokio::test]
async fn a_send_without_a_key_writes_no_row() {
    let fixture = Fixture::new().await;
    let messages = fixture.messages(false);
    messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, None)
        .await
        .unwrap();
    assert_eq!(fixture.sends().len(), 1);
    assert_eq!(fixture.store.pending().await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_refusal_is_stored_and_returned_again_without_a_second_send() {
    let fixture = Fixture::new().await;
    fixture.protocol.refuse_every_call_with(463);
    let messages = fixture.messages(false);
    for _ in 0..2 {
        let error = messages
            .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-2:1"))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            MessageError::Protocol(ProtocolError::Refused { code: 463 })
        ));
    }
    assert_eq!(fixture.sends().len(), 1);
    assert_eq!(
        record(&fixture, "order-2:1").await.state,
        SendState::Failed { code: 463 }
    );
}

#[tokio::test]
async fn a_key_still_pending_is_refused_and_sends_nothing() {
    let fixture = Fixture::new().await;
    leave_pending(&fixture, "order-3:1", false).await;
    let error = fixture
        .messages(false)
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-3:1"))
        .await
        .unwrap_err();
    assert!(matches!(error, MessageError::Pending));
    assert_eq!(fixture.sends().len(), 0);
}

#[tokio::test]
async fn a_crash_between_the_write_and_the_answer_ends_unknown_by_default() {
    let fixture = Fixture::new().await;
    leave_pending(&fixture, "order-4:1", false).await;
    fixture.messages(false).recover().await.unwrap();
    assert_eq!(fixture.sends().len(), 0);
    assert_eq!(
        record(&fixture, "order-4:1").await.state,
        SendState::Unknown
    );
    let error = fixture
        .messages(false)
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-4:1"))
        .await
        .unwrap_err();
    assert!(matches!(error, MessageError::Unknown));
    assert_eq!(fixture.sends().len(), 0);
}

#[tokio::test]
async fn with_resend_on_a_pending_row_goes_out_once_under_its_own_id() {
    let fixture = Fixture::new().await;
    let id = leave_pending(&fixture, "order-5:1", true).await;
    let messages = fixture.messages(true);
    messages.recover().await.unwrap();
    messages.recover().await.unwrap();
    let calls = fixture.sends();
    assert_eq!(calls.len(), 1);
    let Call::SendText { id: sent_id, .. } = &calls[0] else {
        panic!("not a send");
    };
    assert_eq!(*sent_id, bare_id(&id));
    let settled = record(&fixture, "order-5:1").await;
    assert_eq!(settled.state, SendState::Sent);
    assert_eq!(settled.message_id, id);
}

#[tokio::test]
async fn with_resend_on_a_row_that_cannot_be_resent_ends_unknown() {
    let fixture = Fixture::new().await;
    leave_pending(&fixture, "order-6:1", false).await;
    fixture.messages(true).recover().await.unwrap();
    assert_eq!(fixture.sends().len(), 0);
    assert_eq!(
        record(&fixture, "order-6:1").await.state,
        SendState::Unknown
    );
}

#[tokio::test]
async fn message_text_is_not_in_the_database_file() {
    let fixture = Fixture::new().await;
    fixture
        .messages(false)
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-7:1"))
        .await
        .unwrap();
    leave_pending(&fixture, "order-7:2", true).await;
    fixture.messages(true).recover().await.unwrap();
    assert!(!contains(&fixture.database_bytes(), TEXT));
    assert!(!contains(&fixture.database_bytes(), "pesanan"));
}

#[tokio::test]
async fn the_sweep_frees_keys_older_than_seven_days() {
    let fixture = Fixture::new().await;
    let messages = fixture.messages(false);
    messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-8:1"))
        .await
        .unwrap();
    fixture.clock.advance(DAY * 6);
    messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-8:2"))
        .await
        .unwrap();
    fixture.clock.advance(DAY * 2);
    assert_eq!(messages.sweep().await.unwrap(), 2);
    assert!(
        fixture
            .store
            .get(KEY_ID, "order-8:1")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .store
            .get(KEY_ID, "order-8:2")
            .await
            .unwrap()
            .is_some()
    );
    messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-8:1"))
        .await
        .unwrap();
    assert_eq!(fixture.sends().len(), 3);
}

#[tokio::test]
async fn the_same_key_under_another_api_key_or_session_is_a_new_send() {
    let fixture = Fixture::new().await;
    let messages = fixture.messages(false);
    let own = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-9:1"))
        .await
        .unwrap();
    let other_key = messages
        .send_text(&session(), &chat(), TEXT, "worker-b", Some("order-9:1"))
        .await
        .unwrap();
    let beta = SessionName::try_from("beta").unwrap();
    let other_session = messages
        .send_text(&beta, &chat(), TEXT, KEY_ID, Some("order-9:1"))
        .await
        .unwrap();
    assert_ne!(own.id, other_key.id);
    assert_ne!(own.id, other_session.id);
    assert_eq!(fixture.sends().len(), 3);
    let stored = fixture.store.get("worker-b", "order-9:1").await.unwrap();
    assert_eq!(stored.unwrap().message_id, other_key.id);
    assert!(
        fixture
            .store
            .get("worker-c", "order-9:1")
            .await
            .unwrap()
            .is_none()
    );
}

struct FlakyLedger {
    inner: Arc<Store>,
    finish_failures: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl Idempotency for FlakyLedger {
    async fn begin(
        &self,
        key: &SendKey,
        message_id: &MessageId,
        request: Option<&Redacted>,
        now: u64,
    ) -> Result<Reservation, fastwa_core::port::StoreError> {
        self.inner.begin(key, message_id, request, now).await
    }

    async fn finish(
        &self,
        key: &SendKey,
        state: SendState,
    ) -> Result<(), fastwa_core::port::StoreError> {
        let left = self
            .finish_failures
            .load(std::sync::atomic::Ordering::SeqCst);
        if left > 0 {
            self.finish_failures
                .store(left - 1, std::sync::atomic::Ordering::SeqCst);
            return Err(fastwa_core::port::StoreError::Failed("disk is full".into()));
        }
        self.inner.finish(key, state).await
    }

    async fn get(
        &self,
        key_id: &str,
        key: &str,
    ) -> Result<Option<SendRecord>, fastwa_core::port::StoreError> {
        self.inner.get(key_id, key).await
    }

    async fn pending(&self) -> Result<Vec<(SendKey, SendRecord)>, fastwa_core::port::StoreError> {
        self.inner.pending().await
    }

    async fn sweep(&self, created_before: u64) -> Result<u64, fastwa_core::port::StoreError> {
        self.inner.sweep(created_before).await
    }
}

#[tokio::test]
async fn an_accepted_send_is_answered_as_sent_when_the_ledger_write_fails_once() {
    let fixture = Fixture::new().await;
    let ledger = Arc::new(FlakyLedger {
        inner: fixture.store.clone(),
        finish_failures: std::sync::atomic::AtomicUsize::new(1),
    });
    let messages = Messages::new(
        fixture.protocol.clone(),
        ledger,
        fixture.store.clone(),
        fixture.clock.clone(),
        false,
    );
    let clock = fixture.clock.clone();
    let ticker = tokio::spawn(async move {
        loop {
            clock.advance(Duration::from_secs(1));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });

    let sent = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-9:1"))
        .await;
    ticker.abort();

    assert!(sent.is_ok(), "{sent:?}");
    assert_eq!(fixture.sends().len(), 1);
    assert_eq!(record(&fixture, "order-9:1").await.state, SendState::Sent);
}

#[tokio::test]
async fn an_accepted_send_is_answered_as_sent_even_when_the_ledger_never_recovers() {
    let fixture = Fixture::new().await;
    let ledger = Arc::new(FlakyLedger {
        inner: fixture.store.clone(),
        finish_failures: std::sync::atomic::AtomicUsize::new(usize::MAX),
    });
    let messages = Messages::new(
        fixture.protocol.clone(),
        ledger,
        fixture.store.clone(),
        fixture.clock.clone(),
        false,
    );
    let clock = fixture.clock.clone();
    let ticker = tokio::spawn(async move {
        loop {
            clock.advance(Duration::from_secs(1));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });

    let sent = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-9:2"))
        .await;
    ticker.abort();

    assert!(sent.is_ok(), "{sent:?}");
    assert_eq!(fixture.sends().len(), 1);
}

#[tokio::test]
async fn a_refused_send_moves_the_refused_counter() {
    let fixture = Fixture::new().await;
    fixture.protocol.refuse_every_call_with(463);
    let messages = fixture.messages(false);

    let _ = messages
        .send_text(&session(), &chat(), TEXT, KEY_ID, Some("order-7:1"))
        .await;

    let stats = messages.stats();
    assert_eq!(stats.count(0, 1), 1);
    assert_eq!(stats.count(0, 0), 0);
}
