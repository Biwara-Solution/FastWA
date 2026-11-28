use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use fastwa_server::healthcheck::{HealthError, healthcheck};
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
    let outcome = spawn_blocking(move || healthcheck(&format!("[::]:{port}")))
        .await
        .unwrap();
    server.abort();
    outcome.unwrap();
}
