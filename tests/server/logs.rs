use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::Method;
use fastwa_server::logging::subscriber;
use fastwa_tests::rig::working_rig;
use serde_json::json;
use tracing::level_filters::LevelFilter;

const TEXT: &str = "pesanan siap diambil sekarang";
const CAPTION: &str = "foto dagangan terbaru";
const HOOK: &str = "https://hooks-pelanggan.example/jalur-rahasia";
const CHAT: &str = "628000000001@c.us";

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_failing_send_a_refused_webhook_and_a_qr_request_log_none_of_their_content() {
    fastwa_tests::logs::see_every_callsite();
    let captured = Capture::default();
    let sink = captured.clone();
    let _guard =
        tracing::subscriber::set_default(subscriber(LevelFilter::TRACE, move || sink.clone()));
    let rig = working_rig().await;
    rig.protocol.refuse_every_call_with(463);

    let (_, _) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": CHAT, "text": TEXT}),
        )
        .await;
    let (_, _) = rig
        .post(
            "/api/v1/sendImage",
            &json!({"session": "alpha", "chatId": CHAT, "caption": CAPTION,
                    "file": {"mimetype": "image/png", "data": "AAAA"}}),
        )
        .await;
    let (_, _) = rig
        .post(
            "/api/v1/sessions",
            &json!({"name": "beta", "config": {"webhooks": [{"url": HOOK}]}}),
        )
        .await;
    let _ = rig
        .send(
            Method::GET,
            "/api/v1/alpha/auth/qr",
            Some(fastwa_tests::rig::ADMIN_KEY),
            Vec::new(),
        )
        .await;

    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(text.lines().count() > 3, "the capture saw no request");
    for secret in [TEXT, CAPTION, "jalur-rahasia", "628000000001", CHAT] {
        assert!(!text.contains(secret), "the log holds {secret}");
    }
}
