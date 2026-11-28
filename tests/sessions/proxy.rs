use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{
    FailureReason, Protocol, ProtocolEvent, Redacted, SessionRecord, SessionStore,
};
use fastwa_core::sessions::{Jitter, Sessions};
use fastwa_store::{MasterKey, SessionNetwork, Store};
use fastwa_tests::fakes::FakeClock;
use fastwa_whatsapp::{Dialer, Duplex, ProxyEndpoint, SessionTransport, WhatsappProtocol};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::mpsc;
use whatsapp_rust::transport::TransportFactory;

const WHATSAPP_URL: &str = "wss://web.whatsapp.com/ws/chat";

#[derive(Default)]
struct FakeDialer {
    dialed: Mutex<Vec<String>>,
    answers: Mutex<Vec<DuplexStream>>,
}

impl FakeDialer {
    fn answering(stream: DuplexStream) -> Arc<Self> {
        Arc::new(Self {
            dialed: Mutex::default(),
            answers: Mutex::new(vec![stream]),
        })
    }

    fn dialed(&self) -> Vec<String> {
        self.dialed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl Dialer for FakeDialer {
    async fn dial(&self, address: &str) -> io::Result<Box<dyn Duplex>> {
        self.dialed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(address.to_owned());
        let answer = self
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        match answer {
            Some(stream) => Ok(Box::new(stream)),
            None => Err(io::ErrorKind::ConnectionRefused.into()),
        }
    }
}

struct FixedJitter;

impl Jitter for FixedJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

fn proxy(server: &str) -> ProxyEndpoint {
    ProxyEndpoint::parse(&format!(r#"{{"server":"{server}"}}"#)).unwrap()
}

fn factory(
    proxy: Option<ProxyEndpoint>,
    dialer: Arc<FakeDialer>,
) -> (SessionTransport, mpsc::Receiver<ProtocolEvent>) {
    let (events, seen) = mpsc::channel(4);
    (
        SessionTransport::new(WHATSAPP_URL.to_owned(), proxy, dialer, events),
        seen,
    )
}

fn proxy_unreachable() -> ProtocolEvent {
    ProtocolEvent::Disconnected {
        reason: FailureReason::ProxyUnreachable,
    }
}

async fn read_exactly(stream: &mut DuplexStream, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await.unwrap();
    bytes
}

#[tokio::test]
async fn a_refused_proxy_never_produces_a_direct_dial() {
    for server in ["socks5://proxy.internal:1080", "proxy.internal:3128"] {
        let dialer = Arc::new(FakeDialer::default());
        let (factory, mut seen) = factory(Some(proxy(server)), dialer.clone());
        assert!(factory.create_transport().await.is_err());
        let address = server.rsplit("//").next().unwrap();
        assert_eq!(dialer.dialed(), [address]);
        assert_eq!(seen.try_recv().unwrap(), proxy_unreachable());
    }
}

#[tokio::test]
async fn a_proxy_that_answers_no_never_produces_a_direct_dial() {
    let (client, mut stub) = duplex(1024);
    let dialer = FakeDialer::answering(client);
    let (factory, mut seen) = factory(Some(proxy("socks5://proxy.internal:1080")), dialer.clone());
    let proxy_side = tokio::spawn(async move {
        read_exactly(&mut stub, 3).await;
        stub.write_all(&[5, 0]).await.unwrap();
        read_exactly(&mut stub, 5 + "web.whatsapp.com".len() + 2).await;
        stub.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    });
    assert!(factory.create_transport().await.is_err());
    proxy_side.await.unwrap();
    assert_eq!(dialer.dialed(), ["proxy.internal:1080"]);
    assert_eq!(seen.try_recv().unwrap(), proxy_unreachable());
}

#[tokio::test]
async fn without_a_proxy_the_session_dials_whatsapp_itself() {
    let dialer = Arc::new(FakeDialer::default());
    let (factory, mut seen) = factory(None, dialer.clone());
    assert!(factory.create_transport().await.is_err());
    assert_eq!(dialer.dialed(), ["web.whatsapp.com:443"]);
    assert!(seen.try_recv().is_err());
}

#[tokio::test]
async fn socks5_names_the_host_to_the_proxy_and_sends_credentials() {
    let (client, mut stub) = duplex(1024);
    let dialer = FakeDialer::answering(client);
    let endpoint = ProxyEndpoint::parse(
        r#"{"server":"socks5://proxy.internal:1080","username":"u","password":"p"}"#,
    )
    .unwrap();
    let proxy_side = tokio::spawn(async move {
        let greeting = read_exactly(&mut stub, 4).await;
        stub.write_all(&[5, 2]).await.unwrap();
        let credentials = read_exactly(&mut stub, 5).await;
        stub.write_all(&[1, 0]).await.unwrap();
        let name = b"web.whatsapp.com";
        let request = read_exactly(&mut stub, 5 + name.len() + 2).await;
        stub.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        (greeting, credentials, request)
    });
    endpoint
        .connect(&*dialer, "web.whatsapp.com", 443)
        .await
        .map(drop)
        .unwrap();
    let (greeting, credentials, request) = proxy_side.await.unwrap();
    assert_eq!(greeting, [5, 2, 0, 2]);
    assert_eq!(credentials, [1, 1, b'u', 1, b'p']);
    assert_eq!(&request[..5], [5, 1, 0, 3, 16]);
    assert_eq!(&request[5..21], b"web.whatsapp.com");
    assert_eq!(&request[21..], 443u16.to_be_bytes());
}

#[tokio::test]
async fn http_connect_names_the_host_and_sends_credentials() {
    let (client, mut stub) = duplex(1024);
    let dialer = FakeDialer::answering(client);
    let endpoint = ProxyEndpoint::parse(
        r#"{"server":"http://proxy.internal:3128","username":"u","password":"p"}"#,
    )
    .unwrap();
    let proxy_side = tokio::spawn(async move {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stub.read_u8().await.unwrap());
        }
        stub.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .unwrap();
        String::from_utf8(head).unwrap()
    });
    endpoint
        .connect(&*dialer, "web.whatsapp.com", 443)
        .await
        .map(drop)
        .unwrap();
    let head = proxy_side.await.unwrap();
    assert!(head.starts_with("CONNECT web.whatsapp.com:443 HTTP/1.1\r\n"));
    assert!(head.contains("Proxy-Authorization: Basic dTpw\r\n"));
}

#[test]
fn proxy_settings_are_checked_when_read() {
    for valid in [
        "socks5://proxy.internal:1080",
        "socks5h://proxy.internal:1080",
        "http://proxy.internal:3128",
        "proxy.internal:3128",
    ] {
        assert!(
            ProxyEndpoint::parse(&format!(r#"{{"server":"{valid}"}}"#)).is_ok(),
            "{valid}"
        );
    }
    for invalid in [
        "https://proxy.internal:3128",
        "socks4://proxy.internal:1080",
        "proxy.internal",
        "proxy.internal:port",
        ":3128",
        "",
    ] {
        assert!(
            ProxyEndpoint::parse(&format!(r#"{{"server":"{invalid}"}}"#)).is_err(),
            "{invalid}"
        );
    }
    assert!(ProxyEndpoint::parse("not json").is_err());
}

#[tokio::test]
async fn a_dead_proxy_fails_the_session_and_nothing_dials_directly() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([3; 32])).await.unwrap();
    let name = SessionName::try_from("proxied").unwrap();
    store
        .put(&SessionRecord {
            name: name.clone(),
            status: SessionStatus::Stopped,
            config: String::new(),
        })
        .await
        .unwrap();
    store
        .set_session_network(
            &name,
            &SessionNetwork {
                proxy: Some(Redacted::new(r#"{"server":"socks5://127.0.0.1:1"}"#.into())),
                ..SessionNetwork::default()
            },
        )
        .await
        .unwrap();
    let dialer = Arc::new(FakeDialer::default());
    let protocol = Arc::new(WhatsappProtocol::new(store.clone()).with_dialer(dialer.clone()));
    let sessions = Arc::new(Sessions::new(
        protocol.clone(),
        store,
        Arc::new(FakeClock::new(0)),
        Arc::new(FixedJitter),
        1,
    ));
    let running = {
        let sessions = sessions.clone();
        let name = name.clone();
        tokio::spawn(async move { sessions.run(&name).await })
    };
    let mut failed = false;
    for _ in 0..1000 {
        let state = sessions.state(&name);
        if state.status == SessionStatus::Failed {
            assert_eq!(state.reason, Some(FailureReason::ProxyUnreachable));
            failed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    running.abort();
    protocol.stop(&name).await.unwrap();
    assert!(failed, "the session never reached FAILED");
    assert!(
        dialer
            .dialed()
            .iter()
            .all(|address| address == "127.0.0.1:1")
    );
}
