use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use fastwa_core::domain::{ChatId, MessageId, SessionName};
use fastwa_core::media::MediaKind;
use fastwa_core::port::{MediaRef, OutboxQueue, ProtocolEvent, Redacted, Spool};
use fastwa_core::webhooks::RETRY_WINDOW;
use fastwa_server::spool::FileSpool;
use fastwa_server::{AppState, router};
use fastwa_tests::rig::{ADMIN_KEY, Reply, Rig, config, rig_with, working_rig};
use fastwa_whatsapp::download_to_spool;
use serde_json::Value;
use whatsapp_rust::TokioRuntime;
use whatsapp_rust::download::MediaDownloader;
use whatsapp_rust::http::{HttpClient, HttpRequest, HttpResponse};
use whatsapp_rust::wacore::download::{MediaRoute, MediaType};
use whatsapp_rust::wacore::net::StreamingHttpResponse;
use whatsapp_rust::wacore::upload::encrypt_media_streaming;

const CHAT: &str = "628000000001@c.us";
const PICTURE: &[u8] = b"\xFF\xD8\xFF\xE0 the bytes of a picture that arrived";

fn image_ref(direct_path: &str) -> MediaRef {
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

fn message(media: MediaRef, id: &str) -> ProtocolEvent {
    ProtocolEvent::Message {
        id: MessageId::try_from(id).unwrap(),
        chat: ChatId::try_from(CHAT).unwrap(),
        from_me: false,
        timestamp_secs: 1_790_000_000,
        text: Some(Redacted::new("lihat foto ini".to_owned())),
        media: Some(media),
    }
}

async fn payload_of_received(rig: &Rig, event: ProtocolEvent) -> Value {
    let session = SessionName::try_from("alpha").unwrap();
    rig.protocol.emit(&session, event).await;
    for _ in 0..200 {
        for entry in rig.store.due(u64::MAX, 50).await.unwrap() {
            if entry.event.event == "message" {
                let body: Value = serde_json::from_str(entry.event.body.expose()).unwrap();
                return body["payload"].clone();
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the message never reached the outbox");
}

fn path_of(url: &str) -> String {
    url.split_once("/api/v1/files/")
        .map(|(_, token)| format!("/api/v1/files/{token}"))
        .unwrap()
}

async fn fetch(rig: &Rig, path: &str) -> Reply {
    rig.send(Method::GET, path, Some(ADMIN_KEY), Vec::new())
        .await
}

#[tokio::test]
async fn a_received_image_is_served_at_the_url_in_the_webhook() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);

    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000001")).await;

    assert_eq!(payload["hasMedia"], true);
    assert_eq!(payload["body"], "lihat foto ini");
    let media = &payload["media"];
    assert_eq!(media["mimetype"], "image/jpeg");
    assert_eq!(media["filename"], Value::Null);
    let url = media["url"].as_str().unwrap();
    assert!(
        url.starts_with("http://localhost:3000/api/v1/files/"),
        "{url}"
    );
    assert_eq!(url.rsplit('/').next().unwrap().len(), 32);
    let served = fetch(&rig, &path_of(url)).await;
    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(served.bytes, PICTURE);
    assert_eq!(served.headers["content-type"], "image/jpeg");
    assert_eq!(
        served.headers["content-length"],
        PICTURE.len().to_string().as_str()
    );
    assert_eq!(served.headers["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn a_file_that_fails_verification_never_produces_a_url() {
    let rig = working_rig().await;

    let payload = payload_of_received(
        &rig,
        message(image_ref("/v/t/tampered"), "3EB0000000000002"),
    )
    .await;

    assert_eq!(payload["hasMedia"], true);
    assert_eq!(payload["media"], Value::Null);
    assert_eq!(rig.state.files.kept(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn a_message_without_media_has_no_media_field() {
    let rig = working_rig().await;
    let text = ProtocolEvent::Message {
        id: MessageId::try_from("3EB0000000000003").unwrap(),
        chat: ChatId::try_from(CHAT).unwrap(),
        from_me: false,
        timestamp_secs: 1_790_000_000,
        text: Some(Redacted::new("halo".to_owned())),
        media: None,
    };

    let payload = payload_of_received(&rig, text).await;

    assert_eq!(payload["hasMedia"], false);
    assert!(payload.get("media").is_none());
}

#[tokio::test]
async fn a_token_for_one_session_is_404_for_another() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000004")).await;
    let path = path_of(payload["media"]["url"].as_str().unwrap());

    assert_eq!(
        fetch(&rig, &format!("{path}?session=beta")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fetch(&rig, &format!("{path}?session=alpha")).await.status,
        StatusCode::OK
    );
    assert_eq!(fetch(&rig, &path).await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_file_is_gone_after_its_ttl() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000005")).await;
    let path = path_of(payload["media"]["url"].as_str().unwrap());
    assert_eq!(rig.state.spool.files(), 1);

    rig.clock.advance(RETRY_WINDOW + Duration::from_secs(599));
    assert_eq!(fetch(&rig, &path).await.status, StatusCode::OK);
    rig.clock.advance(Duration::from_secs(2));

    assert_eq!(fetch(&rig, &path).await.status, StatusCode::NOT_FOUND);
    assert_eq!(rig.state.files.sweep().await, 1);
    assert_eq!(rig.state.files.kept(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn the_sweep_deletes_expired_files_nobody_asked_for() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000006")).await;

    rig.clock.advance(RETRY_WINDOW + Duration::from_secs(601));

    assert_eq!(rig.state.files.sweep().await, 1);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn the_lifetime_and_the_base_url_come_from_config() {
    let rig = rig_with(
        false,
        &[
            ("FASTWA_FILES_LIFETIME", "30"),
            ("FASTWA_BASE_URL", "http://worker-7:3000/"),
        ],
    )
    .await;
    rig.working_session("alpha").await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000007")).await;
    let url = payload["media"]["url"].as_str().unwrap();
    assert!(
        url.starts_with("http://worker-7:3000/api/v1/files/"),
        "{url}"
    );

    rig.clock.advance(RETRY_WINDOW + Duration::from_secs(31));

    assert_eq!(
        fetch(&rig, &path_of(url)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn unknown_and_malformed_tokens_are_404_and_a_key_is_required() {
    let rig = working_rig().await;

    for path in [
        "/api/v1/files/00000000000000000000000000000000",
        "/api/v1/files/not-a-token",
        "/api/v1/files/..%2F..%2Fetc%2Fpasswd",
    ] {
        assert_eq!(
            fetch(&rig, path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let without_key = rig
        .send(
            Method::GET,
            "/api/v1/files/00000000000000000000000000000000",
            None,
            Vec::new(),
        )
        .await;
    assert_eq!(without_key.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_file_outlives_a_restart_and_the_lifetime_while_the_webhook_retries() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000008")).await;
    let path = path_of(payload["media"]["url"].as_str().unwrap());
    let token = path.rsplit('/').next().unwrap().to_owned();

    rig.clock.advance(Duration::from_secs(3600));
    assert_eq!(fetch(&rig, &path).await.status, StatusCode::OK);

    let data_dir = rig.dir.path().to_string_lossy().into_owned();
    let restarted = AppState::new(
        config(&[("FASTWA_DATA_DIR", data_dir.as_str())]),
        rig.store.clone(),
        rig.protocol.clone(),
        rig.clock.clone(),
    )
    .await
    .unwrap();
    let after_restart = fetch_from(router(restarted.clone()), &path).await;
    assert_eq!(after_restart.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(after_restart.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), PICTURE);

    for entry in std::fs::read_dir(rig.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let on_disk = std::fs::read(path).unwrap();
            assert!(!on_disk.windows(token.len()).any(|w| w == token.as_bytes()));
        }
    }

    rig.clock.advance(RETRY_WINDOW + Duration::from_secs(700));
    let expired = fetch_from(router(restarted.clone()), &path).await;
    assert_eq!(expired.status(), StatusCode::NOT_FOUND);
    assert_eq!(restarted.files.sweep().await, 1);
    assert_eq!(restarted.files.kept(), 0);
    assert_eq!(
        std::fs::read_dir(rig.dir.path().join("spool"))
            .unwrap()
            .count(),
        0
    );
}

async fn fetch_from(router: axum::Router, path: &str) -> axum::http::Response<axum::body::Body> {
    let request = axum::http::Request::builder()
        .uri(path)
        .header("X-Api-Key", ADMIN_KEY)
        .body(axum::body::Body::empty())
        .unwrap();
    tower::ServiceExt::oneshot(router, request).await.unwrap()
}

struct Canned(Vec<u8>);

#[async_trait]
impl HttpClient for Canned {
    async fn execute(&self, _request: HttpRequest) -> whatsapp_rust::anyhow::Result<HttpResponse> {
        Ok(HttpResponse {
            status_code: 200,
            body: self.0.clone(),
        })
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn execute_streaming(
        &self,
        _request: HttpRequest,
    ) -> whatsapp_rust::anyhow::Result<StreamingHttpResponse> {
        Ok(StreamingHttpResponse {
            status_code: 200,
            body: Box::new(Cursor::new(self.0.clone())),
        })
    }
}

struct Encrypted {
    media: MediaRef,
    ciphertext: Vec<u8>,
}

fn encrypted(plain: &[u8]) -> Encrypted {
    let mut ciphertext = Vec::new();
    let info = encrypt_media_streaming(plain, &mut ciphertext, MediaType::Image).unwrap();
    let mut media = image_ref("/v/t/library");
    media.length = plain.len() as u64;
    media.key = info.media_key.to_vec();
    media.file_sha256 = info.file_sha256.to_vec();
    media.file_enc_sha256 = info.file_enc_sha256.to_vec();
    Encrypted { media, ciphertext }
}

async fn download(
    media: &MediaRef,
    ciphertext: Vec<u8>,
) -> (
    Result<(), fastwa_core::port::ProtocolError>,
    Arc<dyn Spool>,
    tempfile::TempDir,
    fastwa_core::port::SpoolId,
) {
    let dir = tempfile::tempdir().unwrap();
    let spool: Arc<dyn Spool> = Arc::new(FileSpool::open(dir.path(), 64 * 1024 * 1024));
    let file = spool.create().unwrap();
    let downloader = MediaDownloader::new(
        Arc::new(Canned(ciphertext)),
        Arc::new(TokioRuntime),
        MediaRoute::default_hosts(),
    );
    let outcome = download_to_spool(media, Arc::clone(&spool), file, |params, writer| {
        let downloader = &downloader;
        async move { downloader.download_to_writer(&params, writer).await }
    })
    .await;
    (outcome, spool, dir, file)
}

fn read_all(spool: &Arc<dyn Spool>, file: fastwa_core::port::SpoolId) -> Vec<u8> {
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut spool.reader_from(file, 0).unwrap(), &mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn the_library_download_is_decrypted_hashed_and_written_to_the_spool() {
    let plain: Vec<u8> = (0..200_000_u32)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    let sealed = encrypted(&plain);

    let (outcome, spool, _dir, file) = download(&sealed.media, sealed.ciphertext).await;

    outcome.unwrap();
    assert_eq!(read_all(&spool, file), plain);
}

#[tokio::test]
async fn a_flipped_ciphertext_byte_fails_the_download() {
    let plain: Vec<u8> = (0..50_000_u32)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    let mut sealed = encrypted(&plain);
    sealed.ciphertext[20_000] ^= 1;

    let (outcome, _spool, _dir, _file) = download(&sealed.media, sealed.ciphertext).await;

    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_file_whose_plaintext_hash_differs_from_the_message_fails_the_download() {
    let plain = vec![9_u8; 4000];
    let mut sealed = encrypted(&plain);
    sealed.media.file_sha256[0] ^= 1;

    let (outcome, _spool, _dir, _file) = download(&sealed.media, sealed.ciphertext).await;

    assert!(outcome.is_err());
}

struct HangingDownloader;

#[async_trait]
impl fastwa_core::port::MediaDownloader for HangingDownloader {
    async fn download(
        &self,
        _media: &MediaRef,
        _spool: &Arc<dyn Spool>,
        _file: fastwa_core::port::SpoolId,
    ) -> Result<(), fastwa_core::port::ProtocolError> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_download_cut_short_leaves_no_spool_file() {
    use fastwa_core::port::MediaIntake;
    let rig = working_rig().await;
    let session = SessionName::try_from("alpha").unwrap();
    let chat = ChatId::try_from(CHAT).unwrap();

    let cut = tokio::time::timeout(
        Duration::from_millis(50),
        rig.state
            .files
            .receive(&session, &chat, image_ref("/v/t/hang"), &HangingDownloader),
    )
    .await;

    assert!(cut.is_err());
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn serving_a_file_queues_no_write() {
    let rig = working_rig().await;
    rig.protocol.serve_media("/v/t/one", PICTURE);
    let payload =
        payload_of_received(&rig, message(image_ref("/v/t/one"), "3EB0000000000009")).await;
    let path = path_of(payload["media"]["url"].as_str().unwrap());
    let before = rig.store.commit_count();

    let served = fetch(&rig, &path).await;

    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(rig.store.commit_count(), before);
}
