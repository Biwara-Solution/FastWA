use std::collections::BTreeSet;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::events::hex;
use fastwa_core::media::MediaKind;
use fastwa_core::port::{MediaRef, OutboxQueue, ProtocolEvent, Redacted};
use fastwa_tests::rig::{ADMIN_KEY, Reply, Rig, working_rig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::probe::{CHAT, key_for};

const BOUNDARY: &str = "isolation-boundary";
const PICTURE: &[u8] = b"\xFF\xD8\xFF\xE0 the bytes of a picture";
const OTHER_CHAT: &str = "628000000002@c.us";
const LEGACY_ROUTES: [&str; 4] = [
    "/api/v1/sendImage",
    "/api/v1/sendVideo",
    "/api/v1/sendVoice",
    "/api/v1/sendFile",
];

async fn two_sessions() -> Rig {
    let rig = working_rig().await;
    rig.working_session("beta").await;
    rig
}

fn legacy_body(session: &str, chat: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "session": session,
        "chatId": chat,
        "file": {"mimetype": "image/jpeg", "data": "/9j/4A=="},
    }))
    .unwrap()
}

fn part(name: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes =
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
            .into_bytes();
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(b"\r\n");
    bytes
}

fn upload(session: &str, chat: &str) -> Vec<u8> {
    let meta = json!({"session": session, "chatId": chat, "kind": "image", "size": PICTURE.len()});
    [
        part("json", meta.to_string().as_bytes()),
        part("file", PICTURE),
        part("digest", hex(Sha256::digest(PICTURE).as_slice()).as_bytes()),
        format!("--{BOUNDARY}--\r\n").into_bytes(),
    ]
    .concat()
}

async fn streamed(rig: &Rig, key: &str, session: &str, chat: &str) -> Reply {
    let request = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/api/v1/send/media")
        .header("X-Api-Key", key)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(axum::body::Body::from(upload(session, chat)))
        .unwrap();
    let response = tower::ServiceExt::oneshot(rig.router.clone(), request)
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        bytes: bytes.to_vec(),
    }
}

async fn legacy(rig: &Rig, route: &str, key: &str, session: &str, chat: &str) -> Reply {
    rig.send(Method::POST, route, Some(key), legacy_body(session, chat))
        .await
}

fn picture_ref(direct_path: &str) -> MediaRef {
    MediaRef {
        kind: MediaKind::Image,
        mimetype: "image/jpeg".to_owned(),
        file_name: None,
        length: PICTURE.len() as u64,
        direct_path: direct_path.to_owned(),
        key: vec![7; 32],
        file_sha256: vec![1; 32],
        file_enc_sha256: vec![2; 32],
        url: None,
    }
}

async fn file_urls(rig: &Rig) -> BTreeSet<String> {
    let mut urls = BTreeSet::new();
    for entry in rig.store.due(u64::MAX, 50).await.unwrap() {
        if entry.event.event == "message" {
            let body: Value = serde_json::from_str(entry.event.body.expose()).unwrap();
            if let Some(url) = body["payload"]["media"]["url"].as_str() {
                urls.insert(url.to_owned());
            }
        }
    }
    urls
}

async fn file_arrives(rig: &Rig, session: &str, id: &str) -> String {
    let path = format!("/v/t/{id}");
    let before = file_urls(rig).await;
    rig.protocol.serve_media(&path, PICTURE);
    rig.protocol
        .emit(
            &SessionName::try_from(session).unwrap(),
            ProtocolEvent::Message {
                id: MessageId::try_from(id).unwrap(),
                chat: ChatId::try_from(CHAT).unwrap(),
                from_me: false,
                timestamp_secs: 1_790_000_000,
                text: Some(Redacted::new("lihat foto ini".to_owned())),
                media: Some(picture_ref(&path)),
            },
        )
        .await;
    for _ in 0..200 {
        if let Some(fresh) = file_urls(rig).await.difference(&before).next() {
            return fresh.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the file never arrived");
}

fn path_of(url: &str) -> String {
    url.split_once("/api/v1/files/")
        .map(|(_, token)| format!("/api/v1/files/{token}"))
        .unwrap()
}

#[tokio::test]
async fn a_key_for_one_session_cannot_send_media_through_another() {
    let rig = two_sessions().await;
    let key = key_for(&rig, &["messages:send"], &["alpha"], &["*"], None).await;
    for route in LEGACY_ROUTES {
        let refused = legacy(&rig, route, &key, "beta", CHAT).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{route}");
        let sent = legacy(&rig, route, &key, "alpha", CHAT).await;
        assert_ne!(sent.status, StatusCode::FORBIDDEN, "{route}");
    }
    let refused = streamed(&rig, &key, "beta", CHAT).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let sent = streamed(&rig, &key, "alpha", CHAT).await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.body);
}

#[tokio::test]
async fn a_media_send_stays_inside_the_recipients_of_the_key() {
    let rig = two_sessions().await;
    let key = key_for(
        &rig,
        &["messages:send"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    for route in LEGACY_ROUTES {
        let refused = legacy(&rig, route, &key, "alpha", OTHER_CHAT).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{route}");
    }
    let refused = streamed(&rig, &key, "alpha", OTHER_CHAT).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let sent = streamed(&rig, &key, "alpha", CHAT).await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.body);
}

#[tokio::test]
async fn a_key_without_the_send_scope_cannot_send_media() {
    let rig = two_sessions().await;
    let key = key_for(&rig, &["messages:read"], &["alpha"], &["*"], None).await;
    for route in LEGACY_ROUTES {
        let refused = legacy(&rig, route, &key, "alpha", CHAT).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{route}");
    }
    let refused = streamed(&rig, &key, "alpha", CHAT).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn media_sends_count_against_the_daily_send_cap() {
    let rig = two_sessions().await;
    let key = key_for(&rig, &["messages:send"], &["alpha"], &["*"], Some(2)).await;
    let first = streamed(&rig, &key, "alpha", CHAT).await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    let second = legacy(&rig, "/api/v1/sendImage", &key, "alpha", CHAT).await;
    assert_ne!(second.status, StatusCode::TOO_MANY_REQUESTS);
    for refused in [
        streamed(&rig, &key, "alpha", CHAT).await,
        legacy(&rig, "/api/v1/sendFile", &key, "alpha", CHAT).await,
    ] {
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(refused.headers.contains_key("retry-after"));
    }
}

#[tokio::test]
async fn a_scoped_key_reads_only_the_files_of_its_own_sessions() {
    let rig = two_sessions().await;
    let alpha_file = path_of(&file_arrives(&rig, "alpha", "3EB0000000000011").await);
    let beta_file = path_of(&file_arrives(&rig, "beta", "3EB0000000000012").await);
    assert_ne!(alpha_file, beta_file);
    let key = key_for(
        &rig,
        &["messages:read"],
        &["alpha"],
        &["628000000001"],
        None,
    )
    .await;
    let no_scope = key_for(&rig, &["messages:send"], &["alpha"], &["*"], None).await;

    let own = rig
        .send(Method::GET, &alpha_file, Some(&key), Vec::new())
        .await;
    assert_eq!(own.status, StatusCode::OK);
    assert_eq!(own.bytes, PICTURE);
    let other = rig
        .send(Method::GET, &beta_file, Some(&key), Vec::new())
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    let unscoped = rig
        .send(Method::GET, &alpha_file, Some(&no_scope), Vec::new())
        .await;
    assert_eq!(unscoped.status, StatusCode::FORBIDDEN);
    let admin = rig
        .send(Method::GET, &beta_file, Some(ADMIN_KEY), Vec::new())
        .await;
    assert_eq!(admin.status, StatusCode::OK);
}

#[tokio::test]
async fn a_scoped_key_reads_only_the_files_of_its_own_recipients() {
    let rig = working_rig().await;
    let file = path_of(&file_arrives(&rig, "alpha", "3EB0000000000013").await);
    for (recipients, expected) in [
        (vec![], StatusCode::NOT_FOUND),
        (vec!["628000000002"], StatusCode::NOT_FOUND),
        (vec!["628000000002", "628000000001"], StatusCode::OK),
        (vec!["*"], StatusCode::OK),
    ] {
        let key = key_for(&rig, &["messages:read"], &["alpha"], &recipients, None).await;
        let reply = rig.send(Method::GET, &file, Some(&key), Vec::new()).await;
        assert_eq!(reply.status, expected, "{recipients:?}");
    }
}
