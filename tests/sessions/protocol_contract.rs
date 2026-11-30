use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{Protocol, ProtocolError, ProtocolEvent};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::FakeProtocol;
use fastwa_whatsapp::{SessionBackend, WhatsappProtocol};
use tokio::time::timeout;
use whatsapp_rust::store::DeviceStore;
use whatsapp_rust::wacore::store::Device;

const MOCK_URL_VARIABLE: &str = "FASTWA_MOCK_WS_URL";
const WAIT: Duration = Duration::from_secs(30);

fn session() -> SessionName {
    SessionName::try_from("contract").unwrap()
}

fn chat() -> ChatId {
    ChatId::try_from("628000000001@c.us").unwrap()
}

async fn adapter() -> (tempfile::TempDir, WhatsappProtocol) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("fastwa.db")).unwrap();
    store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
    (dir, WhatsappProtocol::new(Arc::new(store)))
}

async fn protocol_contract<P: Protocol>(protocol: &P) {
    let mut events = protocol.start(&session()).await.unwrap();
    timeout(WAIT, async {
        loop {
            match events.recv().await {
                Some(ProtocolEvent::Connected(_)) => break,
                Some(_) => {}
                None => panic!("events ended before the session connected"),
            }
        }
    })
    .await
    .unwrap();
    let id = MessageId::try_from("3EB0000000000001").unwrap();
    protocol
        .send_text(&session(), &chat(), &id, "hello")
        .await
        .unwrap();
    protocol.stop(&session()).await.unwrap();
    timeout(WAIT, async { while events.recv().await.is_some() {} })
        .await
        .unwrap();
}

#[tokio::test]
async fn fake_protocol_meets_the_contract() {
    protocol_contract(&FakeProtocol::new(vec![ProtocolEvent::Connected(None)])).await;
}

#[tokio::test]
#[ignore = "needs the WhatsApp mock server at FASTWA_MOCK_WS_URL"]
async fn whatsapp_adapter_meets_the_contract() {
    let url = std::env::var(MOCK_URL_VARIABLE).unwrap();
    let (_dir, protocol) = adapter().await;
    protocol_contract(&protocol.with_websocket_url(url)).await;
}

#[tokio::test]
async fn adapter_refuses_to_send_before_a_session_starts() {
    let (_dir, protocol) = adapter().await;
    let id = MessageId::try_from("3EB0000000000002").unwrap();
    let outcome = protocol.send_text(&session(), &chat(), &id, "hello").await;
    assert!(matches!(outcome, Err(ProtocolError::NotConnected)));
}

#[tokio::test]
async fn adapter_stops_a_session_that_never_started() {
    let (_dir, protocol) = adapter().await;
    protocol.stop(&session()).await.unwrap();
    protocol.logout(&session()).await.unwrap();
}

#[tokio::test]
async fn adapter_refuses_to_log_out_a_paired_session_it_cannot_reach() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([7; 32])).await.unwrap();
    fastwa_tests::seed::sessions(&store, &["contract"]).await;
    let mut device = Device::new();
    device.pn = Some("628000000001@s.whatsapp.net".parse().unwrap());
    SessionBackend::new(store.clone(), session())
        .save(&device)
        .await
        .unwrap();
    let protocol = WhatsappProtocol::new(store.clone())
        .with_websocket_url("ws://127.0.0.1:1".to_owned())
        .with_unlink_wait(Duration::from_millis(300));
    let _events = protocol.start(&session()).await.unwrap();

    let outcome = timeout(WAIT, protocol.logout(&session())).await.unwrap();

    assert!(matches!(outcome, Err(ProtocolError::Failed(_))));
    let kept = SessionBackend::new(store, session()).load().await.unwrap();
    assert!(kept.and_then(|device| device.pn).is_some());
}

#[tokio::test]
async fn a_library_call_that_never_answers_ends_as_an_unknown_failure_at_its_deadline() {
    let outcome = fastwa_whatsapp::within(std::time::Duration::from_millis(20), async {
        std::future::pending::<Result<(), fastwa_core::port::ProtocolError>>().await
    })
    .await;
    assert!(matches!(
        outcome,
        Err(fastwa_core::port::ProtocolError::Failed(_))
    ));
}

fn refusal(code: u16) -> whatsapp_rust::IqError {
    whatsapp_rust::IqError::ServerError {
        code,
        text: String::new(),
        error_type: None,
        backoff: None,
    }
}

#[test]
fn library_errors_map_to_the_protocol_errors_the_ledger_depends_on() {
    use fastwa_core::port::ProtocolError;
    use whatsapp_rust::{ClientError, IqError, SendError};
    assert!(matches!(
        fastwa_whatsapp::failure(&refusal(463)),
        ProtocolError::Refused { code: 463 }
    ));
    assert!(matches!(
        fastwa_whatsapp::failure(&SendError::Iq(refusal(475))),
        ProtocolError::Refused { code: 475 }
    ));
    for connection in [
        &IqError::NotConnected as &(dyn std::error::Error + 'static),
        &ClientError::NotConnected,
        &ClientError::NotLoggedIn,
        &SendError::NotLoggedIn,
        &SendError::Client(ClientError::NotConnected),
    ] {
        assert!(
            matches!(
                fastwa_whatsapp::failure(connection),
                ProtocolError::NotConnected
            ),
            "{connection}"
        );
    }
    assert!(matches!(
        fastwa_whatsapp::failure(&IqError::Timeout),
        ProtocolError::Failed(_)
    ));
}
