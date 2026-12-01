use std::io::Cursor;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::SessionName;
use fastwa_core::port::{ProtocolEvent, Redacted};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{ADMIN_KEY, Reply, Rig, rig};
use serde_json::{Value, json};

const QR_VALUE: &str = "2@fixture-qr-one,c2lnbmFsLWZpeHR1cmU,YWR2LWZpeHR1cmU";
const OTHER_QR_VALUE: &str = "2@fixture-qr-two,c2lnbmFsLWZpeHR1cmU,YWR2LWZpeHR1cmU";
const PHONE: &str = "628000000000";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn qr_event(value: &str) -> ProtocolEvent {
    ProtocolEvent::Qr(Redacted::new(value.to_owned()))
}

async fn started(rig: &Rig, session: &str) {
    rig.protocol.keep_events_open();
    let (status, reply) = rig
        .post("/api/v1/sessions", &json!({"name": session, "start": true}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
}

async fn status_of(rig: &Rig, session: &str) -> String {
    let (_, reply) = rig.get(&format!("/api/v1/sessions/{session}")).await;
    reply["status"].as_str().unwrap().to_owned()
}

async fn emit_until(rig: &Rig, session: &str, event: ProtocolEvent, status: &str) {
    for _ in 0..200 {
        rig.protocol.emit(&name(session), event.clone()).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        if status_of(rig, session).await == status {
            return;
        }
    }
    panic!("session never reached {status}");
}

async fn show_qr(rig: &Rig, session: &str, value: &str) {
    emit_until(rig, session, qr_event(value), "SCAN_QR_CODE").await;
    while rig.protocol.has_unread_events(&name(session)) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn qr_reply(rig: &Rig, query: &str, accept: Option<&str>) -> Reply {
    rig.send_accepting(
        Method::GET,
        &format!("/api/v1/alpha/auth/qr{query}"),
        Some(ADMIN_KEY),
        accept,
        Vec::new(),
    )
    .await
}

async fn wait_for_raw_qr(rig: &Rig, value: &str) {
    for _ in 0..200 {
        if qr_reply(rig, "?format=raw", None).await.body["value"] == value {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the QR never changed");
}

fn decode(bytes: &[u8]) -> (png::OutputInfo, Vec<u8>) {
    let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (info, pixels)
}

fn is_no_store(reply: &Reply) -> bool {
    reply.headers.get("cache-control").unwrap() == "no-store"
}

#[tokio::test]
async fn a_qr_is_refused_before_it_exists_and_after_pairing() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let stopped = qr_reply(&rig, "", None).await;
    assert_eq!(stopped.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(is_no_store(&stopped));

    rig.protocol.keep_events_open();
    rig.protocol.hold_starts();
    rig.post("/api/v1/sessions/alpha/start", &json!({})).await;
    assert_eq!(status_of(&rig, "alpha").await, "STARTING");
    assert_eq!(
        qr_reply(&rig, "", None).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    rig.protocol.release_starts();

    show_qr(&rig, "alpha", QR_VALUE).await;
    assert_eq!(qr_reply(&rig, "", None).await.status, StatusCode::OK);

    emit_until(&rig, "alpha", ProtocolEvent::Connected(None), "WORKING").await;
    assert_eq!(
        qr_reply(&rig, "", None).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn the_qr_comes_as_png_json_or_raw_and_is_never_cached() {
    let rig = rig(false).await;
    started(&rig, "alpha").await;
    show_qr(&rig, "alpha", QR_VALUE).await;

    let image = qr_reply(&rig, "", None).await;
    assert_eq!(image.status, StatusCode::OK);
    assert_eq!(image.headers.get("content-type").unwrap(), "image/png");
    assert!(is_no_store(&image));
    let (info, pixels) = decode(&image.bytes);
    assert_eq!(info.width, info.height);
    let width = info.width as usize;
    assert_eq!(pixels[0], 255);
    assert_eq!(pixels[32 * width + 32], 0);

    let wrapped = qr_reply(&rig, "", Some("application/json")).await;
    assert_eq!(wrapped.status, StatusCode::OK);
    assert!(is_no_store(&wrapped));
    assert_eq!(wrapped.body["mimetype"], "image/png");
    let unwrapped = STANDARD
        .decode(wrapped.body["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(unwrapped, image.bytes);

    let raw = qr_reply(&rig, "?format=raw", None).await;
    assert_eq!(raw.status, StatusCode::OK);
    assert!(is_no_store(&raw));
    assert_eq!(raw.body, json!({"value": QR_VALUE}));

    let bad = qr_reply(&rig, "?format=svg", None).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_new_qr_replaces_the_old_one() {
    let rig = rig(false).await;
    started(&rig, "alpha").await;
    show_qr(&rig, "alpha", QR_VALUE).await;
    let first = qr_reply(&rig, "", None).await.bytes;
    rig.protocol
        .emit(&name("alpha"), qr_event(OTHER_QR_VALUE))
        .await;
    wait_for_raw_qr(&rig, OTHER_QR_VALUE).await;
    assert_ne!(qr_reply(&rig, "", None).await.bytes, first);
}

#[tokio::test]
async fn an_expired_qr_is_not_served_until_a_new_one_arrives() {
    let rig = rig(false).await;
    started(&rig, "alpha").await;
    show_qr(&rig, "alpha", QR_VALUE).await;
    rig.clock.advance(Duration::from_secs(59));
    assert_eq!(qr_reply(&rig, "", None).await.status, StatusCode::OK);
    rig.clock.advance(Duration::from_secs(2));
    let expired = qr_reply(&rig, "", None).await;
    assert_eq!(expired.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!expired.body.to_string().contains(QR_VALUE));

    rig.protocol
        .emit(&name("alpha"), qr_event(OTHER_QR_VALUE))
        .await;
    wait_for_raw_qr(&rig, OTHER_QR_VALUE).await;
}

#[tokio::test]
async fn a_pair_code_is_requested_for_the_phone_and_never_cached() {
    let rig = rig(false).await;
    started(&rig, "alpha").await;
    show_qr(&rig, "alpha", QR_VALUE).await;
    rig.protocol.set_pair_code("WXYZ-2345");

    let reply = rig
        .send_accepting(
            Method::POST,
            "/api/v1/alpha/auth/request-code",
            Some(ADMIN_KEY),
            None,
            serde_json::to_vec(&json!({"phoneNumber": PHONE, "method": null})).unwrap(),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    assert_eq!(reply.body, json!({"code": "WXYZ-2345"}));
    assert!(is_no_store(&reply));
    assert!(rig.protocol.calls().contains(&Call::RequestPairCode {
        session: name("alpha"),
        phone: PHONE.to_owned(),
    }));

    rig.protocol.refuse_every_call_with(400);
    let (status, _) = rig
        .post(
            "/api/v1/alpha/auth/request-code",
            &json!({"phoneNumber": PHONE}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn a_pair_code_request_that_cannot_work_is_refused_without_calling_whatsapp() {
    let rig = rig(false).await;
    rig.post("/api/v1/sessions", &json!({"name": "alpha"}))
        .await;
    let (status, _) = rig
        .post(
            "/api/v1/alpha/auth/request-code",
            &json!({"phoneNumber": PHONE}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    rig.protocol.keep_events_open();
    rig.post("/api/v1/sessions/alpha/start", &json!({})).await;
    show_qr(&rig, "alpha", QR_VALUE).await;
    for body in [
        json!({}),
        json!({"phoneNumber": "+628000000000"}),
        json!({"phoneNumber": "62800000000a"}),
        json!({"phoneNumber": "62800"}),
        json!({"phoneNumber": "6280000000000000"}),
        json!({"phoneNumber": 628_000_000_000_u64}),
    ] {
        let (status, _) = rig.post("/api/v1/alpha/auth/request-code", &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, _) = rig
        .post(
            "/api/v1/ghost/auth/request-code",
            &json!({"phoneNumber": PHONE}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        !rig.protocol
            .calls()
            .iter()
            .any(|call| matches!(call, Call::RequestPairCode { .. }))
    );
}

#[tokio::test]
async fn an_unknown_session_has_no_qr() {
    let rig = rig(false).await;
    let (status, body): (StatusCode, Value) = rig.get("/api/v1/ghost/auth/qr").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["statusCode"], 422);
}
