use std::io::{Read, Write};
use std::net::SocketAddr;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use fastwa_server::healthcheck::{HealthError, dial_address, healthcheck};
use fastwa_server::serve::serve;
use fastwa_tests::rig::rig;
use tokio::task::spawn_blocking;

fn canned_server(answer: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = format!("0.0.0.0:{}", listener.local_addr().unwrap().port());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 512];
        let read = stream.read(&mut request).unwrap();
        stream.write_all(answer.as_bytes()).unwrap();
        String::from_utf8_lossy(&request[..read]).into_owned()
    });
    (bind, handle)
}

#[test]
fn a_200_from_healthz_passes_and_the_request_is_a_plain_get() {
    let (bind, server) = canned_server("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok");
    healthcheck(&bind).unwrap();
    let request = server.join().unwrap();
    assert!(
        request.starts_with("GET /healthz HTTP/1.0\r\n"),
        "{request}"
    );
}

#[test]
fn any_other_status_fails() {
    let (bind, server) = canned_server("HTTP/1.0 503 Service Unavailable\r\n\r\n");
    assert!(matches!(healthcheck(&bind), Err(HealthError::NotOk)));
    server.join().unwrap();
}

#[test]
fn a_closed_port_and_a_bad_bind_fail() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert!(matches!(
        healthcheck(&format!("0.0.0.0:{port}")),
        Err(HealthError::Io(_))
    ));
    assert!(matches!(
        healthcheck("not an address"),
        Err(HealthError::BadBind)
    ));
}

#[tokio::test]
async fn a_sealed_worker_still_passes_through_the_real_router() {
    let rig = rig(true).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(serve(
        listener,
        rig.router.clone(),
        std::future::pending(),
        Duration::from_secs(1),
    ));
    let outcome = spawn_blocking(move || healthcheck(&format!("0.0.0.0:{port}")))
        .await
        .unwrap();
    server.abort();
    outcome.unwrap();
}

#[test]
fn an_unspecified_bind_dials_loopback_of_its_own_family_and_any_other_bind_dials_itself() {
    for (bind, dialed) in [
        ("0.0.0.0:3000", "127.0.0.1:3000"),
        ("[::]:3000", "[::1]:3000"),
        ("10.1.2.3:3000", "10.1.2.3:3000"),
        ("[fd00::5]:3000", "[fd00::5]:3000"),
    ] {
        let bind: SocketAddr = bind.parse().unwrap();
        assert_eq!(dial_address(bind), dialed.parse::<SocketAddr>().unwrap());
    }
}

#[test]
fn a_bind_on_one_address_is_probed_on_that_address() {
    let listener = TcpListener::bind("127.0.0.2:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 512];
        let read = stream.read(&mut request).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .unwrap();
        String::from_utf8_lossy(&request[..read]).into_owned()
    });
    healthcheck(&format!("127.0.0.2:{port}")).unwrap();
    let request = server.join().unwrap();
    assert!(request.contains("Host: 127.0.0.2:"), "{request}");
}

#[test]
fn a_server_that_keeps_the_connection_open_after_its_headers_still_passes_at_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = format!("0.0.0.0:{}", listener.local_addr().unwrap().port());
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 512];
        let _ = stream.read(&mut request).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
            .unwrap();
        let _ = hold.recv();
    });
    let started = Instant::now();
    healthcheck(&bind).unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    release.send(()).unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn healthz_fails_when_a_watched_task_has_ended() {
    let rig = rig(false).await;
    let (status, _) = rig.get("/healthz").await;
    assert_eq!(status, axum::http::StatusCode::OK);

    let sender = tokio::spawn(std::future::pending::<()>());
    rig.state
        .watched
        .watch("webhook sender", sender.abort_handle());
    sender.abort();
    let _ = sender.await;
    let (status, body) = rig.get("/healthz").await;

    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["stopped"][0], "webhook sender");
}

#[tokio::test]
async fn the_store_reports_its_writer_alive() {
    let rig = rig(false).await;
    assert!(rig.store.writer_alive());
}
