use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use fastwa_server::config::{Config, ConfigError, WebhookAllow};
use fastwa_server::logging::{redact, subscriber};
use fastwa_server::serve::serve;
use fastwa_server::{AppState, router};
use fastwa_tests::fakes::{FakeClock, FakeProtocol};
use fastwa_tests::rig::{ADMIN_KEY, MASTER_KEY_HEX, config, rig};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tracing::level_filters::LevelFilter;

const PHONE: &str = "628000000000";

fn version_at_least(version: &str, floor: [u32; 3]) -> bool {
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
    parts == floor || parts[..] > floor[..]
}

#[tokio::test]
async fn ping_and_healthz_answer_and_readyz_follows_the_seal() {
    let sealed = rig(true).await;
    assert_eq!(
        sealed.get("/ping").await,
        (StatusCode::OK, json!({"message": "pong"}))
    );
    assert_eq!(sealed.get("/healthz").await.0, StatusCode::OK);
    let (status, body) = sealed.get("/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], "sealed");

    let open = rig(false).await;
    assert_eq!(open.get("/readyz").await.0, StatusCode::OK);
}

#[tokio::test]
async fn version_names_the_engine_and_clears_the_client_version_floor() {
    let (status, body) = rig(false).await.get("/api/server/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["engine"], "FASTWA");
    assert_eq!(body["tier"], "CORE");
    assert!(body["features"].is_array());
    assert!(version_at_least(
        body["version"].as_str().unwrap(),
        [2026, 6, 1]
    ));
}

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

#[test]
fn a_log_line_never_carries_a_phone_number() {
    let capture = Capture::default();
    let sink = capture.clone();
    let subscriber = subscriber(LevelFilter::INFO, move || sink.clone());
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!("delivered to {PHONE} just now");
        tracing::warn!(chat = %format!("{PHONE}@c.us"), "retrying");
    });
    let output = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert_eq!(output.lines().count(), 2);
    assert!(!output.contains(PHONE), "{output}");
    assert!(output.contains("[redacted]"));
    assert!(output.contains("just now"));
}

#[test]
fn redaction_keeps_short_numbers_and_cuts_long_runs() {
    assert_eq!(redact(b"port 3000 id 1234567"), b"port 3000 id 1234567");
    assert_eq!(redact(b"a62800000000b"), b"a[redacted]b");
    assert_eq!(redact(b"12345678"), b"[redacted]");
    assert_eq!(redact(b""), b"");
}

#[test]
fn redaction_cuts_long_hex_runs_and_phone_numbers_split_by_spaces_or_dashes() {
    let key = "5f1c0ab7d9e24c6e8b3a41f7c2d09e86a1b4c7d3e5f60812934a5b6c7d8e9f01";
    assert_eq!(
        redact(format!("key {key} end").as_bytes()),
        b"key [redacted] end"
    );
    assert_eq!(
        redact(format!("fwk_abcdefabcdef1234.{key}").as_bytes()),
        b"fwk_abcdefabcdef1234.[redacted]"
    );
    assert_eq!(redact("a".repeat(31).as_bytes()), "a".repeat(31).as_bytes());
    assert_eq!(redact("a".repeat(32).as_bytes()), b"[redacted]");
    assert_eq!(
        redact(b"call +62 812-3456-7890 now"),
        b"call +[redacted] now"
    );
    assert_eq!(redact(b"62-81234567"), b"[redacted]");
    assert_eq!(redact(b"12345678-9"), b"[redacted]-9");
    assert_eq!(
        redact(b"at 2026-11-28T10:20:30Z ports 3000 3000"),
        b"at 2026-11-28T10:20:30Z ports 3000 3000"
    );
}

fn lookup(pairs: &[(&'static str, &'static str)]) -> Result<Config, ConfigError> {
    Config::from_lookup(|name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    })
}

#[test]
fn config_reads_fastwa_names_and_applies_defaults() {
    let defaults = lookup(&[("FASTWA_API_KEY", ADMIN_KEY)]).unwrap();
    assert_eq!(defaults.bind.port(), 3000);
    assert_eq!(defaults.max_body_bytes, 1_048_576);
    assert_eq!(defaults.concurrent_starts, 8);
    assert_eq!(defaults.start_deadline, Duration::from_secs(60));
    assert_eq!(defaults.media_download_timeout, Duration::from_secs(120));
    assert_eq!(defaults.admin_key.expose(), ADMIN_KEY);
    assert_eq!(defaults.worker_id, None);

    let named = lookup(&[("FASTWA_API_KEY", OTHER_KEY), ("FASTWA_WORKER_ID", "w1")]).unwrap();
    assert_eq!(named.admin_key.expose(), OTHER_KEY);
    assert_eq!(named.worker_id.as_deref(), Some("w1"));
}

#[test]
fn config_refuses_a_missing_key_and_unreadable_values() {
    for legacy in [
        &[][..],
        &[("WAHA_API_KEY", ADMIN_KEY), ("WHATSAPP_API_KEY", ADMIN_KEY)],
    ] {
        assert_eq!(
            lookup(legacy).unwrap_err(),
            ConfigError::Missing {
                name: "FASTWA_API_KEY"
            }
        );
    }
    for bad in [
        ("FASTWA_BIND", "not an address"),
        ("FASTWA_MAX_BODY_BYTES", "0"),
        ("FASTWA_RATE_LIMIT_BURST", "-1"),
        ("FASTWA_START_DEADLINE_SECONDS", "0"),
        ("FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS", "0"),
        ("FASTWA_MASTER_KEY", "abcd"),
        ("FASTWA_WEBHOOK_ALLOW", "https://channels:8080/hooks"),
        ("FASTWA_LOG_LEVEL", "loud"),
    ] {
        assert!(
            matches!(
                lookup(&[("FASTWA_API_KEY", ADMIN_KEY), bad]),
                Err(ConfigError::Invalid { .. })
            ),
            "{bad:?}"
        );
    }
    lookup(&[
        ("FASTWA_API_KEY", ADMIN_KEY),
        ("FASTWA_MASTER_KEY", MASTER_KEY_HEX),
    ])
    .unwrap();
}

#[test]
fn webhook_allow_matches_hosts_and_ports_only() {
    let allow = WebhookAllow::parse("channels:8080, Hooks.internal ,").unwrap();
    for permitted in [
        "http://channels:8080/webhooks/a",
        "https://hooks.internal/x",
        "http://HOOKS.internal:9000/x",
    ] {
        assert!(allow.permits(permitted), "{permitted}");
    }
    for refused in [
        "http://channels:9090/x",
        "http://channels/x",
        "http://channels.evil.com:8080/x",
        "http://channels:8080@evil.com/x",
        "http://evil.com/?channels:8080",
        "ftp://hooks.internal/x",
        "hooks.internal/x",
        "",
    ] {
        assert!(!allow.permits(refused), "{refused}");
    }
    assert!(!WebhookAllow::default().permits("http://channels:8080/x"));
}

async fn raw_get(address: std::net::SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

async fn started(
    drain: Duration,
) -> (
    std::net::SocketAddr,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(fastwa_store::Store::open(&dir.path().join("fastwa.db")).unwrap());
    let state = AppState::new(
        config(&[]),
        store,
        Arc::new(FakeProtocol::new(Vec::new())),
        Arc::new(FakeClock::new(0)),
    )
    .await
    .unwrap();
    let app = router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    let handle = tokio::spawn(async move {
        let _keep = dir;
        serve(
            listener,
            app,
            async {
                let _ = stopped.await;
            },
            drain,
        )
        .await
        .unwrap();
    });
    (address, stop, handle)
}

#[tokio::test]
async fn shutdown_returns_once_connections_are_done() {
    let (address, stop, handle) = started(Duration::from_secs(30)).await;
    assert!(raw_get(address, "/ping").await.starts_with("HTTP/1.1 200"));
    let began = Instant::now();
    stop.send(()).unwrap();
    handle.await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn shutdown_cuts_a_stuck_connection_after_the_drain_window() {
    let (address, stop, handle) = started(Duration::from_millis(300)).await;
    let mut stuck = TcpStream::connect(address).await.unwrap();
    stuck
        .write_all(b"GET /ping HTTP/1.1\r\nHost: t\r\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let began = Instant::now();
    stop.send(()).unwrap();
    handle.await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_signal_cache_setting_has_no_default_and_refuses_zero() {
    let defaults = lookup(&[("FASTWA_API_KEY", ADMIN_KEY)]).unwrap();
    assert_eq!(defaults.signal_cache_bytes, None);
    let set = lookup(&[
        ("FASTWA_API_KEY", ADMIN_KEY),
        ("FASTWA_SIGNAL_CACHE_BYTES", "1048576"),
    ])
    .unwrap();
    assert_eq!(set.signal_cache_bytes, Some(1_048_576));
    assert!(
        lookup(&[
            ("FASTWA_API_KEY", ADMIN_KEY),
            ("FASTWA_SIGNAL_CACHE_BYTES", "0"),
        ])
        .is_err()
    );
}

const OTHER_KEY: &str = "0123456789abcdef0123456789abcdef-other";

#[test]
fn an_admin_key_shorter_than_32_characters_is_refused_at_start() {
    const SHORT: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    const EXACT: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    assert_eq!(SHORT.len(), 31);
    assert_eq!(EXACT.len(), 32);
    assert!(matches!(
        lookup(&[("FASTWA_API_KEY", SHORT)]),
        Err(fastwa_server::config::ConfigError::Invalid {
            name: "FASTWA_API_KEY",
            ..
        })
    ));
    assert!(lookup(&[("FASTWA_API_KEY", EXACT)]).is_ok());
}

#[test]
fn the_server_sources_assign_no_field_of_the_state_after_it_is_built() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/fastwa-server/src");
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for field in [
            "capacity",
            "webhook_stats",
            "converter",
            "media_jobs",
            "spool",
            "files",
        ] {
            assert!(
                !text.contains(&format!("state.{field} =")),
                "{} assigns state.{field} after construction",
                path.display()
            );
        }
    }
}

#[test]
fn the_process_entry_points_call_the_supervisor_and_not_a_route_module() {
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/fastwa-server/src");
    for file in ["main.rs", "unseal.rs"] {
        let text = std::fs::read_to_string(source.join(file)).unwrap();
        for module in ["sessions::", "sending::"] {
            let named = text
                .lines()
                .any(|line| line.contains(module) && !line.contains("fastwa_core::sessions::"));
            assert!(!named, "{file} names {module}");
        }
    }
}
