use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, Method, StatusCode};
use fastwa_server::logging::subscriber;
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig};
use tracing::level_filters::LevelFilter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn ping(rig: &Rig, id: Option<&str>) -> HeaderMap {
    let headers: Vec<(&str, &str)> = id.map(|id| ("X-Request-Id", id)).into_iter().collect();
    rig.send_with(Method::GET, "/ping", None, &headers, Vec::new())
        .await
        .headers
}

fn echoed(headers: &HeaderMap) -> &str {
    headers["x-request-id"].to_str().unwrap()
}

#[tokio::test]
async fn every_answer_carries_a_request_id_and_its_log_lines_carry_it_too() {
    fastwa_tests::logs::see_every_callsite();
    let capture = Capture::default();
    let sink = capture.clone();
    let _logging =
        tracing::subscriber::set_default(subscriber(LevelFilter::DEBUG, move || sink.clone()));
    let rig = rig(false).await;

    let first = ping(&rig, None).await;
    let second = ping(&rig, None).await;
    assert_eq!(echoed(&first).len(), 16);
    assert_ne!(echoed(&first), echoed(&second));

    assert_eq!(
        echoed(&ping(&rig, Some("client-7f3a.9")).await),
        "client-7f3a.9"
    );
    let too_long = "x".repeat(65);
    for hostile in ["has space", too_long.as_str(), "tab\there", "quote\"in"] {
        let replaced = ping(&rig, Some(hostile)).await;
        assert_ne!(echoed(&replaced), hostile);
        assert_eq!(echoed(&replaced).len(), 16);
    }

    let refused = rig
        .send_with(
            Method::GET,
            "/api/v1/sessions",
            None,
            &[("X-Request-Id", "abc-1")],
            Vec::new(),
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(echoed(&refused.headers), "abc-1");

    let sent = rig
        .send_with(
            Method::POST,
            "/api/v1/sendText",
            Some(ADMIN_KEY),
            &[("X-Request-Id", "trace-42")],
            br#"{"session":"nope","chatId":"x","text":"secret words"}"#.to_vec(),
        )
        .await;
    assert_ne!(sent.status, StatusCode::OK);
    let output = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(output.contains(r#""request_id":"trace-42""#), "{output}");
    assert!(output.contains("/api/v1/sendText"), "{output}");
    assert!(!output.contains("secret words"), "{output}");
}
