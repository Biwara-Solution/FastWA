use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::media::MediaKind;
use fastwa_core::port::{AckLevel, MediaRef, PresenceState, ProtocolEvent, Redacted};
use fastwa_core::sessions::Jitter;
use fastwa_core::webhooks::sign;
use fastwa_server::config::WebhookAllow;
use fastwa_server::webhooks::WebhookSender;
use fastwa_tests::rig::{Rig, rig_with};
use fastwa_tests::sink::{Recorded, WebhookServer};
use serde_json::{Value, json};

use crate::fixtures::{Fixture, canonical, load, mask_volatile};

const SESSION: &str = "wv_0a1b2c3d_99887766_AbCdEfGh-_1";
const COMPAT_MEDIA_PATH: &str = "/v/t/compat";
const LINK_SECRET: &str = "the-links-webhook-secret";
const START_MILLIS: u64 = 1_790_000_100_000;
const EVENTS: [&str; 8] = [
    "message",
    "message.any",
    "message.ack",
    "message.edited",
    "message.revoked",
    "message.reaction",
    "presence.update",
    "session.status",
];

struct NoJitter;

impl Jitter for NoJitter {
    fn fraction(&self) -> f64 {
        0.0
    }
}

fn text<'a>(spec: &'a Value, key: &str) -> &'a str {
    spec[key].as_str().unwrap_or_default()
}

fn protocol_event(spec: &Value) -> ProtocolEvent {
    let id = || MessageId::try_from(text(spec, "id")).unwrap();
    let chat = || ChatId::try_from(text(spec, "chat")).unwrap();
    let from_me = spec["from_me"] == json!(true);
    let timestamp_secs = spec["timestamp"].as_u64().unwrap_or_default();
    match text(spec, "kind") {
        "message" => ProtocolEvent::Message {
            id: id(),
            chat: chat(),
            from_me,
            timestamp_secs,
            text: Some(Redacted::new(text(spec, "text").to_owned())),
            media: spec.get("media").map(|media| MediaRef {
                kind: MediaKind::Image,
                mimetype: text(media, "mimetype").to_owned(),
                file_name: media["filename"].as_str().map(str::to_owned),
                length: 0,
                direct_path: COMPAT_MEDIA_PATH.to_owned(),
                key: Vec::new(),
                file_sha256: Vec::new(),
                file_enc_sha256: Vec::new(),
                url: None,
            }),
        },
        "ack" => ProtocolEvent::Ack {
            id: id(),
            chat: chat(),
            level: match text(spec, "level") {
                "server" => AckLevel::Server,
                "device" => AckLevel::Device,
                "read" => AckLevel::Read,
                _ => AckLevel::Played,
            },
        },
        "edited" => ProtocolEvent::Edited {
            id: id(),
            chat: chat(),
            from_me,
            timestamp_secs,
            text: Redacted::new(text(spec, "text").to_owned()),
        },
        "revoked" => ProtocolEvent::Revoked {
            id: id(),
            chat: chat(),
            from_me,
            timestamp_secs,
        },
        "reaction" => ProtocolEvent::Reaction {
            id: id(),
            chat: chat(),
            from_me,
            target_from_me: spec["target_from_me"] == json!(true),
            timestamp_secs,
            emoji: text(spec, "emoji").to_owned(),
        },
        "presence" => ProtocolEvent::Presence {
            chat: chat(),
            state: match text(spec, "state") {
                "online" => PresenceState::Online,
                "typing" => PresenceState::Typing,
                "recording" => PresenceState::Recording,
                "paused" => PresenceState::Paused,
                _ => PresenceState::Offline,
            },
        },
        "disconnected" => ProtocolEvent::Disconnected {
            reason: serde_json::from_value(spec["reason"].clone()).unwrap(),
        },
        other => panic!("unknown event kind {other}"),
    }
}

async fn linked_rig(sink: &WebhookServer) -> Rig {
    let allowed = sink.url().replace("http://", "").replace("/hook", "");
    let rig = rig_with(false, &[("FASTWA_WEBHOOK_ALLOW", allowed.as_str())]).await;
    rig.clock.advance(Duration::from_millis(START_MILLIS));
    rig.protocol.keep_events_open();
    let config = json!({
        "metadata": {"link.id": "l-1"},
        "webhooks": [{
            "url": sink.url(),
            "events": EVENTS,
            "hmac": {"key": LINK_SECRET},
        }],
    });
    let (status, body) = rig
        .post(
            "/api/v1/sessions",
            &json!({"name": SESSION, "start": true, "config": config}),
        )
        .await;
    assert_eq!(status, 201, "{body}");
    rig.wait_working(SESSION).await;
    rig
}

fn selected(fixture: &Value, delivered: &Recorded) -> Option<Value> {
    let body: Value = serde_json::from_str(&delivered.body).ok()?;
    if body["event"] != fixture["envelope"]["event"] {
        return None;
    }
    let chosen = fixture["select"].as_object().is_none_or(|select| {
        select
            .iter()
            .all(|(pointer, wanted)| body.pointer(pointer) == Some(wanted))
    });
    chosen.then_some(body)
}

async fn delivery(
    fixture: &Value,
    sender: &WebhookSender,
    sink: &WebhookServer,
) -> Option<(Value, Recorded)> {
    for _ in 0..200 {
        sender.wake();
        for delivered in sink.requests() {
            if let Some(body) = selected(fixture, &delivered) {
                return Some((body, delivered));
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    None
}

fn unreadable(body: &Value, reads: &Value) -> Option<String> {
    for (pointer, wanted) in reads.as_object()? {
        let wanted = wanted.as_str()?;
        let (kind, nullable) = wanted
            .strip_suffix('?')
            .map_or((wanted, false), |kind| (kind, true));
        let found = body.pointer(pointer);
        let fits = match found {
            None | Some(Value::Null) => nullable,
            Some(Value::String(_)) => kind == "string",
            Some(Value::Bool(_)) => kind == "boolean",
            Some(Value::Object(_)) => kind == "object",
            Some(Value::Array(_)) => kind == "array",
            Some(value) => kind == "integer" && (value.is_i64() || value.is_u64()),
        };
        if !fits {
            return Some(format!(
                "{pointer} is {found:?}, the client reads a {wanted}"
            ));
        }
    }
    None
}

async fn replay(fixture: &Fixture) -> Option<String> {
    let json = &fixture.json;
    let sink = WebhookServer::start().await;
    let rig = linked_rig(&sink).await;
    rig.protocol
        .serve_media(COMPAT_MEDIA_PATH, b"\xFF\xD8\xFF compat picture");
    let sender = Arc::new(WebhookSender::new(
        rig.store.clone(),
        rig.clock.clone(),
        Arc::new(NoJitter),
        WebhookAllow::parse("127.0.0.1").unwrap(),
    ));
    let task = tokio::spawn(Arc::clone(&sender).run());
    if json["event"].is_object() {
        let session = SessionName::try_from(SESSION).unwrap();
        rig.protocol
            .emit(&session, protocol_event(&json["event"]))
            .await;
    }

    let found = delivery(json, &sender, &sink).await;
    task.abort();
    let Some((mut body, delivered)) = found else {
        return Some("the webhook never arrived".to_owned());
    };
    let signature = delivered.headers.get("x-webhook-hmac");
    if signature != Some(&sign(LINK_SECRET, delivered.body.as_bytes())) {
        return Some(format!("signature {signature:?} does not verify"));
    }
    if delivered
        .headers
        .get("x-webhook-hmac-algorithm")
        .map(String::as_str)
        != Some("sha512")
    {
        return Some("the algorithm header is not sha512".to_owned());
    }
    for header in ["x-webhook-request-id", "x-webhook-timestamp"] {
        if !delivered.headers.contains_key(header) {
            return Some(format!("{header} is missing"));
        }
    }
    if let Some(mismatch) = unreadable(&body, &json["reads"]) {
        return Some(mismatch);
    }
    mask_volatile(&mut body, &json["volatile"]);
    let (actual, expected) = (canonical(&body), canonical(&json["envelope"]));
    (actual != expected).then(|| format!("envelope {actual} instead of {expected}"))
}

#[tokio::test]
async fn every_webhook_fixture_replays_byte_for_byte() {
    let mut mismatches = Vec::new();
    for fixture in load("webhooks") {
        if let Some(mismatch) = replay(&fixture).await {
            mismatches.push(format!("{}: {mismatch}", fixture.file.display()));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn the_signature_is_the_hmac_sha512_hex_the_client_checks() {
    let rfc_4231_case_2 = "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea250554\
                           9758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737";
    assert_eq!(
        sign("Jefe", b"what do ya want for nothing?"),
        rfc_4231_case_2
    );
}
