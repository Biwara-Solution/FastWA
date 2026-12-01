use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{FailureReason, PresenceState, ProtocolEvent, Redacted};
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig_with};
use serde_json::{Value, json};

use crate::fixtures::{Fixture, canonical, load, mask_volatile};

fn text<'a>(step: &'a Value, key: &str) -> &'a str {
    step[key].as_str().unwrap_or_default()
}

fn chat(value: &str) -> ChatId {
    ChatId::try_from(value).unwrap()
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(10)).await;
}

async fn show_qr(rig: &Rig, name: &str, value: &str) {
    rig.protocol.keep_events_open();
    let (status, body) = rig
        .post("/api/v1/sessions", &json!({"name": name, "start": true}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let session = SessionName::try_from(name).unwrap();
    for _ in 0..200 {
        let event = ProtocolEvent::Qr(Redacted::new(value.to_owned()));
        rig.protocol.emit(&session, event).await;
        settle().await;
        if rig.get(&format!("/api/v1/sessions/{name}")).await.1["status"] == "SCAN_QR_CODE" {
            return;
        }
    }
    panic!("{name} never showed a QR code");
}

async fn show_presence(rig: &Rig, name: &str, target: &str, state: PresenceState) {
    let path = format!("/api/v1/{name}/presence/{target}");
    rig.get(&path).await;
    let session = SessionName::try_from(name).unwrap();
    for _ in 0..200 {
        let event = ProtocolEvent::Presence {
            chat: chat(target),
            state,
        };
        rig.protocol.emit(&session, event).await;
        settle().await;
        if rig.get(&path).await.1["presences"][0].is_object() {
            return;
        }
    }
    panic!("{name} never saw presence for {target}");
}

async fn fail_session(rig: &Rig, name: &str, reason: FailureReason) {
    rig.working_session(name).await;
    let session = SessionName::try_from(name).unwrap();
    rig.protocol
        .emit(&session, ProtocolEvent::Disconnected { reason })
        .await;
    for _ in 0..200 {
        settle().await;
        if rig.get(&format!("/api/v1/sessions/{name}")).await.1["status"] == "FAILED" {
            return;
        }
    }
    panic!("{name} never failed");
}

async fn arrange(rig: &Rig, step: &Value) {
    let name = text(step, "name");
    match text(step, "op") {
        "working_session" => rig.working_session(name).await,
        "fail_session" => {
            let reason = serde_json::from_value(step["reason"].clone()).unwrap();
            fail_session(rig, name, reason).await;
        }
        "create_session" => {
            let (status, body) = rig.post("/api/v1/sessions", &json!({"name": name})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        "qr" => show_qr(rig, name, text(step, "value")).await,
        "pair_code" => rig.protocol.set_pair_code(text(step, "code")),
        "know_number" => rig
            .protocol
            .know_number(text(step, "phone"), chat(text(step, "chat"))),
        "know_lid" => rig
            .protocol
            .know_lid(&chat(text(step, "lid")), chat(text(step, "pn"))),
        "picture_url" => rig.protocol.set_picture_url(text(step, "url")),
        "presence" => show_presence(rig, name, text(step, "chat"), PresenceState::Online).await,
        "send_text" => {
            let body = json!({"session": name, "chatId": text(step, "chat"), "text": "Nota siap"});
            let (status, reply) = rig.post("/api/v1/sendText", &body).await;
            assert_eq!(status, StatusCode::CREATED, "{reply}");
        }
        "send_text_keyed" => {
            let body = json!({"session": name, "chatId": text(step, "chat"), "text": "Nota siap"});
            let reply = rig
                .send_with(
                    Method::POST,
                    "/api/v1/sendText",
                    Some(ADMIN_KEY),
                    &[("Idempotency-Key", text(step, "key"))],
                    serde_json::to_vec(&body).unwrap(),
                )
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        }
        "refuse" => rig
            .protocol
            .refuse_every_call_with(u16::try_from(step["code"].as_u64().unwrap()).unwrap()),
        other => panic!("unknown arrange step {other}"),
    }
}

async fn replay(fixture: &Fixture) -> Option<String> {
    let json = &fixture.json;
    let rig = rig_with(false, &[("FASTWA_WEBHOOK_ALLOW", "channels:8090")]).await;
    for step in json["arrange"].as_array().unwrap_or(&Vec::new()) {
        arrange(&rig, step).await;
    }

    let request = &json["request"];
    let method = Method::from_bytes(text(request, "method").as_bytes()).unwrap();
    let key = (request["without_key"] != json!(true)).then_some(ADMIN_KEY);
    let headers: Vec<(&str, &str)> = request["headers"]
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(name, value)| (name.as_str(), value.as_str().unwrap()))
                .collect()
        })
        .unwrap_or_default();
    let body = request
        .get("body")
        .map(|body| serde_json::to_vec(body).unwrap())
        .unwrap_or_default();
    let reply = rig
        .send_with(method, text(request, "path"), key, &headers, body)
        .await;

    let response = &json["response"];
    let status = response["status"].as_u64().unwrap();
    if u64::from(reply.status.as_u16()) != status {
        return Some(format!(
            "status {} instead of {status}: {}",
            reply.status, reply.body
        ));
    }
    if response["body"].is_null() {
        return (!reply.bytes.is_empty()).then(|| format!("body {} instead of none", reply.body));
    }
    let mut actual = reply.body;
    mask_volatile(&mut actual, &response["volatile"]);
    let (actual, expected) = (canonical(&actual), canonical(&response["body"]));
    (actual != expected).then(|| format!("body {actual} instead of {expected}"))
}

#[tokio::test]
async fn every_http_fixture_replays_byte_for_byte() {
    let mut mismatches = Vec::new();
    for fixture in load("http") {
        if let Some(mismatch) = replay(&fixture).await {
            mismatches.push(format!("{}: {mismatch}", fixture.file.display()));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}",
        mismatches.join(
            "
"
        )
    );
}

#[test]
fn every_v2_fixture_records_the_wavely_commit_and_file_it_was_written_from() {
    let v2: Vec<Fixture> = load("http")
        .into_iter()
        .filter(|fixture| {
            fixture
                .file
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("v2_"))
        })
        .collect();
    assert!(v2.len() >= 4);
    for fixture in v2 {
        let source = fixture.json["source"].as_str().unwrap_or_default();
        let mut parts = source.split_whitespace();
        assert_eq!(parts.next(), Some("wavely"), "{}", fixture.file.display());
        let commit = parts.next().unwrap_or_default();
        assert!(
            commit.len() >= 7 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{}",
            fixture.file.display()
        );
        assert!(
            parts
                .next()
                .is_some_and(|path| path.starts_with("wavely-be/internal/adapter/waha/")),
            "{}",
            fixture.file.display()
        );
    }
}
