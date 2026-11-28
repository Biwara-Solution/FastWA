use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::port::{Clock, FailureReason, Protocol, ProtocolEvent, Redacted};
use fastwa_tests::fakes::{Call, FakeClock, FakeProtocol};

fn chat() -> ChatId {
    ChatId::try_from("628000000000@c.us").unwrap()
}

fn script() -> Vec<ProtocolEvent> {
    vec![
        ProtocolEvent::Qr(Redacted::new("qr-1".into())),
        ProtocolEvent::Connected(None),
        ProtocolEvent::Message {
            id: MessageId::try_from("3EB0000000000001").unwrap(),
            chat: chat(),
            from_me: false,
            timestamp_secs: 1_700_000_000,
            text: Some(Redacted::new("hello".into())),
            media: None,
        },
        ProtocolEvent::Disconnected {
            reason: FailureReason::ConnectionLost,
        },
        ProtocolEvent::LoggedOut {
            reason: FailureReason::LoggedOut,
        },
    ]
}

async fn drain(mut events: tokio::sync::mpsc::Receiver<ProtocolEvent>) -> Vec<ProtocolEvent> {
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        seen.push(event);
    }
    seen
}

#[tokio::test]
async fn fake_protocol_replays_the_script_in_order() {
    let protocol = FakeProtocol::new(script());
    let name = SessionName::try_from("default").unwrap();

    let events = protocol.start(&name).await.unwrap();

    assert_eq!(drain(events).await, script());
    assert_eq!(protocol.calls(), vec![Call::Start(name)]);
}

#[tokio::test]
async fn fake_protocol_replays_again_after_a_restart() {
    let protocol = FakeProtocol::new(script());
    let name = SessionName::try_from("default").unwrap();

    protocol.start(&name).await.unwrap();
    let events = protocol.start(&name).await.unwrap();

    assert_eq!(drain(events).await, script());
}

#[tokio::test]
async fn fake_protocol_records_sends_with_the_caller_id() {
    let protocol = FakeProtocol::new(Vec::new());
    let name = SessionName::try_from("default").unwrap();
    let id = MessageId::try_from("3EB0000000000002").unwrap();

    protocol.send_text(&name, &chat(), &id, "hi").await.unwrap();

    assert_eq!(
        protocol.calls(),
        vec![Call::SendText {
            session: name,
            chat: chat(),
            id,
        }]
    );
}

#[tokio::test]
async fn fake_clock_sleep_ends_only_when_time_is_advanced() {
    let clock = Arc::new(FakeClock::new(1_000));
    let sleeper = tokio::spawn({
        let clock = Arc::clone(&clock);
        async move { clock.sleep(Duration::from_secs(5)).await }
    });

    tokio::task::yield_now().await;
    assert!(!sleeper.is_finished());

    clock.advance(Duration::from_secs(4));
    tokio::task::yield_now().await;
    assert!(!sleeper.is_finished());

    clock.advance(Duration::from_secs(1));
    sleeper.await.unwrap();
    assert_eq!(clock.now_millis(), 6_000);
}

#[test]
fn debug_output_hides_secrets() {
    let event = ProtocolEvent::Qr(Redacted::new("qr-secret".into()));
    assert!(!format!("{event:?}").contains("qr-secret"));
}
