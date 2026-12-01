use std::io::Write;
use std::sync::{Arc, Mutex};

use fastwa_mcp::logging::subscriber;
use serde_json::{Value, json};

use crate::rig::{API_KEY, Rig};

const NUMBER: &str = "628000000001";
const TEXT: &str = "pesanan siap diambil";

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

async fn logged_send(rig: &Rig) -> (String, Vec<Value>) {
    fastwa_tests::logs::see_every_callsite();
    let capture = Capture::default();
    let sink = capture.clone();
    let server = Arc::clone(&rig.server);
    let message = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "send_text",
            "arguments": {"session": "alpha", "chatId": format!("{NUMBER}@c.us"), "text": TEXT}
        }
    });
    tokio::task::spawn_blocking(move || {
        tracing::subscriber::with_default(subscriber(move || sink.clone()), || {
            server.handle(&message)
        })
    })
    .await
    .unwrap();
    let output = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    let lines = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (output, lines)
}

#[tokio::test]
async fn a_tool_call_writes_one_json_line_without_the_text_the_number_or_the_key() {
    let rig = Rig::new(&["messages:send"], &[NUMBER]).await;
    let (output, lines) = logged_send(&rig).await;
    assert_eq!(lines.len(), 1, "{output}");
    assert_eq!(lines[0]["level"], "INFO");
    assert_eq!(lines[0]["fields"]["tool"], "send_text");
    assert_eq!(lines[0]["fields"]["outcome"], "ok");
    assert!(lines[0]["timestamp"].is_string());
    for secret in [TEXT, NUMBER, API_KEY] {
        assert!(!output.contains(secret), "{output}");
    }
}

#[tokio::test]
async fn a_refused_call_logs_the_status_and_still_no_text() {
    let rig = Rig::new(&["messages:send"], &[NUMBER]).await;
    rig.fake.answer_next(
        429,
        json!({"statusCode": 429, "message": "daily send cap reached"}),
    );
    let (output, lines) = logged_send(&rig).await;
    assert_eq!(lines.len(), 1, "{output}");
    assert_eq!(lines[0]["level"], "WARN");
    assert_eq!(lines[0]["fields"]["outcome"], "error");
    assert_eq!(lines[0]["fields"]["status"], 429);
    for secret in [TEXT, NUMBER, API_KEY, "cap reached"] {
        assert!(!output.contains(secret), "{output}");
    }
}
