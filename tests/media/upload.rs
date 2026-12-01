use std::convert::Infallible;
use std::io::Read;
use std::sync::Mutex;
use std::thread::{self, ThreadId};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use fastwa_core::events::hex;
use fastwa_core::media::MediaKind;
use fastwa_core::port::{Spool, SpoolError, SpoolId};
use fastwa_server::media::append_blocking;
use fastwa_tests::rig::{ADMIN_KEY, Rig, rig_with, working_rig};
use futures_util::stream;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const BOUNDARY: &str = "fastwa-test-boundary";
const CHAT: &str = "628000000001@c.us";

fn jpeg(len: usize) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend((0..len.saturating_sub(4)).map(|index| u8::try_from(index % 251).unwrap()));
    bytes
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes).as_slice())
}

fn part(headers: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("--{BOUNDARY}\r\n{headers}\r\n\r\n").into_bytes();
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(b"\r\n");
    bytes
}

fn json_part(meta: &Value) -> Vec<u8> {
    part(
        "Content-Disposition: form-data; name=\"json\"\r\nContent-Type: application/json",
        meta.to_string().as_bytes(),
    )
}

fn file_part(bytes: &[u8]) -> Vec<u8> {
    part(
        "Content-Disposition: form-data; name=\"file\"; filename=\"nota.jpg\"\r\nContent-Type: application/octet-stream",
        bytes,
    )
}

fn digest_part(digest: &str) -> Vec<u8> {
    part(
        "Content-Disposition: form-data; name=\"digest\"",
        digest.as_bytes(),
    )
}

fn close() -> Vec<u8> {
    format!("--{BOUNDARY}--\r\n").into_bytes()
}

fn meta(file: &[u8]) -> Value {
    json!({
        "session": "alpha",
        "chatId": CHAT,
        "kind": "image",
        "size": file.len(),
        "caption": "Nota siap",
    })
}

fn upload(meta: &Value, file: &[u8], digest: &str) -> Vec<u8> {
    [
        json_part(meta),
        file_part(file),
        digest_part(digest),
        close(),
    ]
    .concat()
}

fn frames(bytes: &[u8], size: usize) -> Body {
    let pieces: Vec<Result<Bytes, Infallible>> = bytes
        .chunks(size)
        .map(|piece| Ok(Bytes::copy_from_slice(piece)))
        .collect();
    Body::from_stream(stream::iter(pieces))
}

fn stalling(first: &[u8]) -> Body {
    let head: Vec<Result<Bytes, Infallible>> = vec![Ok(Bytes::copy_from_slice(first))];
    Body::from_stream(futures_util::StreamExt::chain(
        stream::iter(head),
        stream::pending(),
    ))
}

async fn post_body(
    rig: &Rig,
    body: Body,
    extra: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/send/media")
        .header("X-Api-Key", ADMIN_KEY)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        );
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    let response = rig
        .router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post_bytes(rig: &Rig, body: &[u8]) -> (StatusCode, Value) {
    let (status, _, reply) = post_body(rig, Body::from(body.to_vec()), &[]).await;
    (status, reply)
}

#[tokio::test]
async fn a_valid_upload_is_sent_with_its_bytes_and_leaves_no_spool_file() {
    let rig = working_rig().await;
    let file = jpeg(150_000);

    let (status, reply) = post_bytes(&rig, &upload(&meta(&file), &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["hasMedia"], true);
    assert_eq!(reply["fromMe"], true);
    assert_eq!(reply["to"], CHAT);
    assert!(reply["id"].as_str().unwrap().starts_with("true_"));
    let sent = rig.protocol.media();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].kind, MediaKind::Image);
    assert_eq!(sent[0].mimetype, "image/jpeg");
    assert_eq!(sent[0].caption.as_deref(), Some("Nota siap"));
    assert_eq!(sent[0].bytes, file);
    assert_eq!(rig.state.spool.files(), 0);
    assert_eq!(rig.state.spool.used_bytes(), 0);
}

#[tokio::test]
async fn the_parser_copes_with_a_body_cut_into_tiny_frames() {
    let rig = working_rig().await;
    let file = jpeg(3000);
    let body = upload(&meta(&file), &file, &sha256_hex(&file));

    for size in [1, 7, 64] {
        let (status, _, reply) = post_body(&rig, frames(&body, size), &[]).await;
        assert_eq!(status, StatusCode::CREATED, "frames of {size}: {reply}");
    }

    assert!(rig.protocol.media().iter().all(|sent| sent.bytes == file));
}

#[tokio::test]
async fn a_file_that_contains_the_delimiter_is_refused_not_cut_short() {
    let rig = working_rig().await;
    let mut file = jpeg(100);
    file.extend_from_slice(format!("\r\n--{BOUNDARY}x\r\n-").as_bytes());
    file.extend_from_slice(&jpeg(100));

    let (status, reply) = post_bytes(&rig, &upload(&meta(&file), &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(rig.protocol.media().len(), 0);
}

#[tokio::test]
async fn a_hash_mismatch_is_422_and_nothing_is_sent() {
    let rig = working_rig().await;
    let file = jpeg(5000);

    let (status, reply) = post_bytes(&rig, &upload(&meta(&file), &file, &"0".repeat(64))).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn one_byte_over_the_declared_size_is_413() {
    let rig = working_rig().await;
    let file = jpeg(5000);
    let mut declared = meta(&file);
    declared["size"] = json!(file.len() - 1);

    let (status, _) = post_bytes(&rig, &upload(&declared, &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_file_smaller_than_declared_is_422() {
    let rig = working_rig().await;
    let file = jpeg(5000);
    let mut declared = meta(&file);
    declared["size"] = json!(file.len() + 1);

    let (status, _) = post_bytes(&rig, &upload(&declared, &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_declared_size_over_the_limit_is_refused_before_the_file_is_read() {
    let rig = rig_with(false, &[("FASTWA_MAX_MEDIA_BYTES", "1000")]).await;
    let file = jpeg(5000);
    let mut declared = meta(&file);
    declared["size"] = json!(5000);
    rig.working_session("alpha").await;
    let first_frame = [
        json_part(&declared),
        format!("--{BOUNDARY}\r\n").into_bytes(),
    ]
    .concat();

    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        post_body(&rig, stalling(&first_frame), &[]),
    )
    .await
    .expect("the route waited for the file instead of refusing the size");

    assert_eq!(outcome.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_content_length_far_over_the_limit_is_refused_up_front() {
    let rig = rig_with(false, &[("FASTWA_MAX_MEDIA_BYTES", "1000")]).await;

    let (status, _, _) = post_body(&rig, Body::empty(), &[("Content-Length", "10000000")]).await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_executable_named_jpg_is_422() {
    let rig = working_rig().await;
    let mut file = b"\x7fELF\x02\x01\x01\x00".to_vec();
    file.resize(2000, 0);

    let (status, reply) = post_bytes(&rig, &upload(&meta(&file), &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_slow_body_is_cut_and_its_spool_file_deleted() {
    let rig = working_rig().await;
    let file = jpeg(5000);
    let mut file_start = part("Content-Disposition: form-data; name=\"file\"", b"abc");
    file_start.truncate(file_start.len() - 2);
    let head = [json_part(&meta(&file)), file_start].concat();

    let (status, _, _) = post_body(&rig, stalling(&head), &[]).await;

    assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_nested_multipart_is_400() {
    let rig = working_rig().await;
    let file = jpeg(5000);
    let nested = part(
        "Content-Disposition: form-data; name=\"file\"\r\nContent-Type: multipart/mixed; boundary=inner",
        &file,
    );
    let body = [
        json_part(&meta(&file)),
        nested,
        digest_part(&sha256_hex(&file)),
        close(),
    ]
    .concat();

    let (status, reply) = post_bytes(&rig, &body).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(rig.protocol.media().len(), 0);
}

#[tokio::test]
async fn parts_out_of_order_missing_or_extra_are_400() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let digest = sha256_hex(&file);
    let bodies = [
        [
            file_part(&file),
            json_part(&meta(&file)),
            digest_part(&digest),
            close(),
        ]
        .concat(),
        [json_part(&meta(&file)), file_part(&file), close()].concat(),
        [
            json_part(&meta(&file)),
            file_part(&file),
            digest_part(&digest),
            digest_part(&digest),
            close(),
        ]
        .concat(),
        b"not multipart at all".to_vec(),
        [
            json_part(&meta(&file)),
            file_part(&file),
            digest_part(&digest),
        ]
        .concat(),
    ];
    for body in bodies {
        let (status, reply) = post_bytes(&rig, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    }
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn part_headers_over_8_kb_are_400() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let padding = "x".repeat(9000);
    let heavy = part(
        &format!("Content-Disposition: form-data; name=\"json\"\r\nX-Padding: {padding}"),
        meta(&file).to_string().as_bytes(),
    );
    let body = [
        heavy,
        file_part(&file),
        digest_part(&sha256_hex(&file)),
        close(),
    ]
    .concat();

    let (status, _) = post_bytes(&rig, &body).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_request_that_is_not_multipart_is_400_and_unknown_json_fields_are_422() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let response = rig
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/send/media")
                .header("X-Api-Key", ADMIN_KEY)
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let mut extra = meta(&file);
    extra["replyTo"] = json!("x");
    let (status, _) = post_bytes(&rig, &upload(&extra, &file, &sha256_hex(&file))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_session_that_is_not_working_is_refused() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let mut elsewhere = meta(&file);
    elsewhere["session"] = json!("missing");

    let (status, _) = post_bytes(&rig, &upload(&elsewhere, &file, &sha256_hex(&file))).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_same_idempotency_key_sends_once() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let body = upload(&meta(&file), &file, &sha256_hex(&file));

    let (first, headers_one, one) = post_body(
        &rig,
        Body::from(body.clone()),
        &[("Idempotency-Key", "out-7:1")],
    )
    .await;
    let (second, _, two) =
        post_body(&rig, Body::from(body), &[("Idempotency-Key", "out-7:1")]).await;

    assert_eq!(first, StatusCode::CREATED);
    assert_eq!(second, StatusCode::CREATED);
    assert_eq!(one["id"], two["id"]);
    assert_eq!(rig.protocol.media().len(), 1);
    assert!(headers_one.get("retry-after").is_none());
}

fn stalled_upload(rig: &Rig, session: &str, file: &[u8]) -> tokio::task::JoinHandle<()> {
    let mut declared = meta(file);
    declared["session"] = json!(session);
    let first_frame = [
        json_part(&declared),
        format!("--{BOUNDARY}\r\n").into_bytes(),
    ]
    .concat();
    let body = stalling(&first_frame);
    let router = rig.router.clone();
    tokio::spawn(async move {
        let _ = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/send/media")
                    .header("X-Api-Key", ADMIN_KEY)
                    .header(
                        "Content-Type",
                        format!("multipart/form-data; boundary={BOUNDARY}"),
                    )
                    .body(body)
                    .unwrap(),
            )
            .await;
    })
}

async fn upload_for(rig: &Rig, session: &str, file: &[u8]) -> (StatusCode, HeaderMap, Value) {
    let mut declared = meta(file);
    declared["session"] = json!(session);
    let body = upload(&declared, file, &sha256_hex(file));
    post_body(rig, Body::from(body), &[]).await
}

#[tokio::test]
async fn the_69th_concurrent_job_is_429() {
    let rig = working_rig().await;
    let file = jpeg(2000);
    let names: Vec<String> = (0..10).map(|number| format!("s{number}")).collect();
    for name in &names {
        rig.working_session(name).await;
    }
    let held: Vec<_> = (0..68)
        .map(|index| stalled_upload(&rig, &names[index / 8], &file))
        .collect();
    for _ in 0..500 {
        if rig.state.media_jobs.in_system() == 68 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.state.media_jobs.in_system(), 68);

    let (status, headers, reply) = upload_for(&rig, &names[9], &file).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{reply}");
    assert!(headers.get("retry-after").is_some());
    for task in held {
        task.abort();
    }
}

#[tokio::test]
async fn a_ninth_upload_of_one_session_is_429_while_another_session_is_still_admitted() {
    let rig = working_rig().await;
    rig.working_session("beta").await;
    let file = jpeg(2000);
    let held: Vec<_> = (0..8)
        .map(|_| stalled_upload(&rig, "alpha", &file))
        .collect();
    for _ in 0..500 {
        if rig.state.media_jobs.in_system() == 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.state.media_jobs.in_system(), 8);

    let (ninth, headers, _) = upload_for(&rig, "alpha", &file).await;
    let (other, _, reply) = upload_for(&rig, "beta", &file).await;

    assert_eq!(ninth, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.get("retry-after").is_some());
    assert_eq!(other, StatusCode::CREATED, "{reply}");
    for task in held {
        task.abort();
    }
}

#[tokio::test]
async fn a_voice_note_and_a_video_are_sent_with_their_length() {
    let rig = working_rig().await;
    let note = crate::duration::opus_note(0, 48_000 * 4);
    let clip = crate::duration::mp4_with(&crate::duration::mvhd_v0(1000, 12_400), false);

    for (kind, file) in [("voice", &note), ("video", &clip)] {
        let mut declared = meta(file);
        declared["kind"] = json!(kind);
        declared.as_object_mut().unwrap().remove("caption");
        let (status, reply) = post_bytes(&rig, &upload(&declared, file, &sha256_hex(file))).await;
        assert_eq!(status, StatusCode::CREATED, "{kind}: {reply}");
    }

    let sent = rig.protocol.media();
    assert_eq!(sent[0].seconds, Some(4));
    assert_eq!(sent[1].seconds, Some(12));
}

#[derive(Default)]
struct NotingSpool {
    writers: Mutex<Vec<ThreadId>>,
}

impl Spool for NotingSpool {
    fn create(&self) -> Result<SpoolId, SpoolError> {
        Ok(SpoolId(1))
    }

    fn append(&self, _id: SpoolId, _bytes: &[u8]) -> Result<(), SpoolError> {
        self.writers.lock().unwrap().push(thread::current().id());
        Ok(())
    }

    fn reset(&self, _id: SpoolId) -> Result<(), SpoolError> {
        Ok(())
    }

    fn finish(&self, _id: SpoolId) -> Result<u64, SpoolError> {
        Ok(0)
    }

    fn length(&self, _id: SpoolId) -> Result<u64, SpoolError> {
        Ok(0)
    }

    fn reader_from(&self, _id: SpoolId, _offset: u64) -> Result<Box<dyn Read + Send>, SpoolError> {
        Err(SpoolError::NotFound)
    }

    fn remove(&self, _id: SpoolId) {}
}

#[tokio::test]
async fn a_spool_write_runs_off_the_task_that_serves_the_request() {
    let spool = std::sync::Arc::new(NotingSpool::default());

    append_blocking(spool.clone(), SpoolId(1), vec![1, 2, 3])
        .await
        .unwrap();

    let writers = spool.writers.lock().unwrap();
    assert_eq!(writers.len(), 1);
    assert_ne!(writers[0], thread::current().id());
}
