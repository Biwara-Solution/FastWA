use std::io::Read;
use std::sync::Arc;

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::media::MediaKind;
use fastwa_core::port::{Spool, SpoolId};
use fastwa_server::spool::FileSpool;
use fastwa_tests::rig::{Rig, rig_with, working_rig};
use fastwa_whatsapp::{SpoolSource, stage_encrypted};
use serde_json::{Value, json};
use whatsapp_rust::wacore::download::{DownloadUtils, MediaType};
use whatsapp_rust::wacore::upload::UploadSource;

const CHAT: &str = "628000000000@c.us";

fn jpeg(len: usize) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend((0..len.saturating_sub(4)).map(|index| u8::try_from(index % 251).unwrap()));
    bytes
}

fn mp4() -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x18];
    bytes.extend_from_slice(b"ftypisom");
    bytes.resize(2000, 7);
    bytes
}

fn ogg() -> Vec<u8> {
    let mut bytes = b"OggS".to_vec();
    bytes.resize(2000, 9);
    bytes
}

fn pdf() -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    bytes.resize(3000, b'x');
    bytes
}

fn request(file: &[u8], mimetype: &str) -> Value {
    json!({
        "session": "alpha",
        "chatId": CHAT,
        "file": {
            "mimetype": mimetype,
            "filename": "nota.bin",
            "data": STANDARD.encode(file),
        },
    })
}

async fn send(rig: &Rig, route: &str, body: &Value) -> (StatusCode, Value) {
    rig.post(route, body).await
}

#[tokio::test]
async fn each_kind_is_sent_with_its_type_name_and_caption() {
    let rig = working_rig().await;
    let cases = [
        (
            "/api/v1/sendImage",
            jpeg(3000),
            "image/jpeg",
            MediaKind::Image,
        ),
        ("/api/v1/sendVideo", mp4(), "video/mp4", MediaKind::Video),
        (
            "/api/v1/sendVoice",
            ogg(),
            "audio/ogg; codecs=opus",
            MediaKind::Voice,
        ),
        (
            "/api/v1/sendFile",
            pdf(),
            "application/pdf",
            MediaKind::File,
        ),
    ];
    for (route, file, ..) in &cases {
        let mut body = request(file, "application/octet-stream");
        body["caption"] = json!("Nota siap");
        let (status, reply) = send(&rig, route, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{route}: {reply}");
        assert_eq!(reply["hasMedia"], true, "{route}");
        assert!(
            reply["id"].as_str().unwrap().starts_with("true_"),
            "{route}"
        );
    }

    let sent = rig.protocol.media();
    assert_eq!(sent.len(), 4);
    for (sent, (route, file, mimetype, kind)) in sent.iter().zip(&cases) {
        assert_eq!(sent.kind, *kind, "{route}");
        assert_eq!(sent.mimetype, *mimetype, "{route}");
        assert_eq!(sent.bytes, *file, "{route}");
    }
    assert_eq!(sent[3].file_name.as_deref(), Some("nota.bin"));
    assert_eq!(sent[0].caption.as_deref(), Some("Nota siap"));
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_body_larger_than_the_json_cap_still_reaches_the_media_routes() {
    let rig = working_rig().await;
    let file = jpeg(1_200_000);

    let (status, reply) = send(&rig, "/api/v1/sendImage", &request(&file, "image/jpeg")).await;

    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(rig.protocol.media()[0].bytes, file);
    let (status, _) = rig
        .post(
            "/api/v1/sendText",
            &json!({"session": "alpha", "chatId": CHAT, "text": "x".repeat(1_200_000)}),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_file_over_the_limit_is_413_and_leaves_nothing() {
    let rig = rig_with(false, &[("FASTWA_MAX_MEDIA_BYTES", "100000")]).await;
    rig.working_session("alpha").await;

    let (status, _) = send(
        &rig,
        "/api/v1/sendImage",
        &request(&jpeg(100_001), "image/jpeg"),
    )
    .await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_url_bad_base64_or_the_wrong_type_is_422() {
    let rig = working_rig().await;
    let url = json!({"session": "alpha", "chatId": CHAT, "file": {"mimetype": "image/jpeg", "url": "http://169.254.169.254/x"}});
    let (status, reply) = send(&rig, "/api/v1/sendImage", &url).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");

    let mut broken = request(&jpeg(100), "image/jpeg");
    broken["file"]["data"] = json!("not base64 !!");
    let (status, _) = send(&rig, "/api/v1/sendImage", &broken).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _) = send(&rig, "/api/v1/sendImage", &request(&pdf(), "image/jpeg")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let missing = json!({"session": "alpha", "chatId": CHAT, "file": {"mimetype": "image/jpeg"}});
    let (status, _) = send(&rig, "/api/v1/sendImage", &missing).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_refused_media_send_is_502_and_the_key_replays_the_refusal() {
    let rig = working_rig().await;
    rig.protocol.refuse_every_call_with(463);
    let body = request(&jpeg(2000), "image/jpeg");

    let first = rig
        .post_with_header("/api/v1/sendImage", ("Idempotency-Key", "out-9:1"), &body)
        .await;
    let again = rig
        .post_with_header("/api/v1/sendImage", ("Idempotency-Key", "out-9:1"), &body)
        .await;

    assert_eq!(first.0, StatusCode::BAD_GATEWAY);
    assert!(first.1["message"].as_str().unwrap().contains("463"));
    assert_eq!(again.0, StatusCode::BAD_GATEWAY);
    assert_eq!(rig.protocol.media().len(), 1);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn the_same_key_sends_a_media_message_once() {
    let rig = working_rig().await;
    let body = request(&jpeg(2000), "image/jpeg");

    let one = rig
        .post_with_header("/api/v1/sendImage", ("Idempotency-Key", "out-1:1"), &body)
        .await;
    let two = rig
        .post_with_header("/api/v1/sendImage", ("Idempotency-Key", "out-1:1"), &body)
        .await;

    assert_eq!(one.0, StatusCode::CREATED);
    assert_eq!(one.1["id"], two.1["id"]);
    assert_eq!(rig.protocol.media().len(), 1);
}

fn staged(spool: &Arc<dyn Spool>, plain: &[u8]) -> (SpoolId, [u8; 32], u64) {
    let source = spool.create().unwrap();
    spool.append(source, plain).unwrap();
    spool.finish(source).unwrap();
    let target = spool.create().unwrap();
    let info = stage_encrypted(spool, source, target, MediaType::Document).unwrap();
    (target, info.media_key, info.file_length)
}

fn read_all(spool: &Arc<dyn Spool>, id: SpoolId, offset: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    spool
        .reader_from(id, offset)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn spool() -> (tempfile::TempDir, Arc<dyn Spool>) {
    let dir = tempfile::tempdir().unwrap();
    let spool: Arc<dyn Spool> = Arc::new(FileSpool::open(dir.path(), 64 * 1024 * 1024));
    (dir, spool)
}

#[test]
fn the_staged_bytes_are_whatsapp_media_encryption_and_decrypt_back() {
    let (_dir, spool) = spool();
    let plain = jpeg(300_000);

    let (staged, key, length) = staged(&spool, &plain);

    let cipher = read_all(&spool, staged, 0);
    assert_eq!(length, plain.len() as u64);
    assert!(cipher.len() > plain.len());
    assert!(
        !cipher
            .windows(64)
            .any(|window| plain[1000..1064] == *window)
    );
    let mut decrypted = Vec::new();
    DownloadUtils::decrypt_stream_to_writer(
        cipher.as_slice(),
        &key,
        MediaType::Document,
        &mut decrypted,
    )
    .unwrap();
    assert_eq!(decrypted, plain);
}

#[test]
fn a_changed_staged_byte_fails_the_media_check() {
    let (_dir, spool) = spool();
    let (staged, key, _) = staged(&spool, &jpeg(10_000));
    let mut cipher = read_all(&spool, staged, 0);
    let last = cipher.len() - 1;
    cipher[last] ^= 1;

    let outcome = DownloadUtils::decrypt_stream_to_writer(
        cipher.as_slice(),
        &key,
        MediaType::Document,
        &mut Vec::new(),
    );

    assert!(outcome.is_err());
}

#[test]
fn an_upload_can_resume_from_any_offset_of_the_staged_file() {
    let (_dir, spool) = spool();
    let (staged, _, _) = staged(&spool, &jpeg(400_000));
    let source = SpoolSource::new(Arc::clone(&spool), staged).unwrap();
    let whole = read_all(&spool, staged, 0);
    assert_eq!(source.len(), whole.len() as u64);

    for offset in [0_u64, 1, 65_535, 65_536, 131_072, 200_001, source.len() - 1] {
        let mut resumed = Vec::new();
        source
            .reader_from(offset)
            .unwrap()
            .read_to_end(&mut resumed)
            .unwrap();
        assert_eq!(
            resumed,
            whole[usize::try_from(offset).unwrap()..],
            "{offset}"
        );
    }
}
