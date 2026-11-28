use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{Protocol, ProtocolError, ProtocolEvent};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::FakeProtocol;
use fastwa_whatsapp::WhatsappProtocol;
use tokio::time::timeout;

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
