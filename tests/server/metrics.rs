use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::{Outbox, OutboxEvent, OutboxQueue, Redacted};
use fastwa_server::metrics;
use fastwa_tests::rig::{ADMIN_KEY, MASTER_KEY_HEX, Rig, rig};
use serde_json::json;
use tower::ServiceExt;

const ALERTS: &str = include_str!("../../deploy/alerts.yml");
const SESSION: &str = "wv_alpha";
const CHAT: &str = "628000000001@c.us";
const HMAC_SECRET: &str = "hmac-secret-zq41";
const PROXY_SECRET: &str = "proxy-secret-zq42";
const PROXY_USER: &str = "proxy-user-zq43";
const STATUSES: [&str; 5] = ["STOPPED", "STARTING", "SCAN_QR_CODE", "WORKING", "FAILED"];

fn chat_event(key: &str) -> OutboxEvent {
    OutboxEvent {
        session: SessionName::try_from(SESSION).unwrap(),
        chat: Some(ChatId::try_from(CHAT).unwrap()),
        event: "message".into(),
        key: key.into(),
        body: Redacted::new(format!("{{\"payload\": {{\"body\": \"hello {CHAT}\"}}}}")),
    }
}

async fn enqueue(rig: &Rig, key: &str, now: u64) {
    fastwa_tests::seed::sessions(&rig.store, &[SESSION]).await;
    Outbox::commit(
        &*rig.store,
        &SessionName::try_from(SESSION).unwrap(),
        Vec::new(),
        vec![chat_event(key)],
        now,
    )
    .await
    .unwrap();
}

async fn scrape(rig: &Rig) -> String {
    let app = metrics::router(rig.state.clone());
    let request = Request::get("/metrics").body(Body::empty()).unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn has_sample(body: &str, line: &str) -> bool {
    body.lines().any(|candidate| candidate == line)
}

fn sample_value(body: &str, name: &str) -> f64 {
    body.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
        .unwrap()
}

#[tokio::test]
async fn no_label_or_value_carries_a_chat_id_number_or_session_secret() {
    let rig = rig(false).await;
    let create = json!({"name": SESSION, "config": {
        "webhooks": [{"url": "http://channels:8080/h", "hmac": {"key": HMAC_SECRET}}],
        "proxy": {"server": "proxy.internal:3128", "username": PROXY_USER, "password": PROXY_SECRET},
    }});
    let (status, _) = rig.post("/api/v1/sessions", &create).await;
    assert_eq!(status, StatusCode::CREATED);
    enqueue(&rig, "evt_one", 0).await;
    enqueue(&rig, "evt_two", 0).await;
    let entry = OutboxQueue::due(&*rig.store, 0, 10)
        .await
        .unwrap()
        .remove(0);
    OutboxQueue::dead_letter(&*rig.store, entry.id)
        .await
        .unwrap();

    let body = scrape(&rig).await;
    for secret in [
        CHAT,
        "628000000001",
        HMAC_SECRET,
        PROXY_SECRET,
        PROXY_USER,
        ADMIN_KEY,
        MASTER_KEY_HEX,
        SESSION,
        "hello",
    ] {
        assert!(!body.contains(secret), "{secret} leaked into the metrics");
    }
    for line in body.lines().filter(|line| line.contains('{')) {
        let (_, labels) = line.split_once('{').unwrap();
        let (labels, _) = labels.split_once('}').unwrap();
        let (name, _) = labels.split_once('=').unwrap();
        assert!(
            ["status", "outcome", "kind", "le", "reason", "series"].contains(&name),
            "unexpected labels: {line}"
        );
    }
}

#[tokio::test]
async fn the_series_the_alerts_read_follow_the_worker() {
    let rig = rig(false).await;
    rig.clock.advance(Duration::from_secs(1000));
    enqueue(&rig, "evt_one", 400_000).await;

    let body = scrape(&rig).await;
    for line in [
        "fastwa_sealed 0",
        "fastwa_outbox_pending 1",
        "fastwa_outbox_oldest_pending_seconds 600",
        "fastwa_webhook_dead_letters 0",
        "fastwa_webhook_dead_total 0",
        "fastwa_last_backup_timestamp_seconds 0",
        "fastwa_time_seconds 1000",
        "fastwa_start_time_seconds 1000",
        "fastwa_rss_bytes 50000",
        "fastwa_memory_limit_bytes 1000",
        "fastwa_disk_total_bytes 1000",
    ] {
        assert!(has_sample(&body, line), "missing {line}\n{body}");
    }
    for status in STATUSES {
        let count = u8::from(status == "STOPPED");
        let line = format!("fastwa_sessions{{status=\"{status}\"}} {count}");
        assert!(has_sample(&body, &line), "missing {line}");
    }

    let entry = OutboxQueue::due(&*rig.store, 400_000, 10)
        .await
        .unwrap()
        .remove(0);
    OutboxQueue::dead_letter(&*rig.store, entry.id)
        .await
        .unwrap();
    let body = scrape(&rig).await;
    for line in [
        "fastwa_outbox_pending 0",
        "fastwa_outbox_oldest_pending_seconds 0",
        "fastwa_webhook_dead_letters 1",
        "fastwa_webhook_dead_total 1",
    ] {
        assert!(has_sample(&body, line), "missing {line}");
    }
    assert_eq!(rig.get("/readyz").await.0, StatusCode::OK);

    rig.clock
        .advance(std::time::Duration::from_secs(1_700_000_001));
    let backup = rig
        .send(Method::GET, "/api/v1/backup", Some(ADMIN_KEY), Vec::new())
        .await;
    assert_eq!(backup.status, StatusCode::OK);
    let body = scrape(&rig).await;
    assert!(sample_value(&body, "fastwa_last_backup_timestamp_seconds") > 1_700_000_000.0);
}

#[tokio::test]
async fn a_sealed_worker_still_answers_and_says_so() {
    let body = scrape(&rig(true).await).await;
    assert!(has_sample(&body, "fastwa_sealed 1"));
}

#[tokio::test]
async fn working_sessions_are_counted_by_status() {
    let rig = rig(false).await;
    rig.working_session(SESSION).await;
    let body = scrape(&rig).await;
    assert!(has_sample(&body, "fastwa_sessions{status=\"WORKING\"} 1"));
    assert!(has_sample(&body, "fastwa_sessions{status=\"STOPPED\"} 0"));
}

#[tokio::test]
async fn the_alert_file_has_thirteen_rules_that_read_only_series_the_worker_emits() {
    assert_eq!(ALERTS.matches("- alert: ").count(), 13);
    let rig = rig(false).await;
    let body = scrape(&rig).await;
    let series: Vec<&str> = body
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split([' ', '{']).next())
        .collect();
    let read: Vec<&str> = ALERTS
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .filter(|word| word.starts_with("fastwa_"))
        .collect();
    assert!(read.len() >= 8);
    for name in read {
        assert!(series.contains(&name), "{name} is not emitted");
    }
}

#[tokio::test]
async fn the_signal_cache_is_visible_on_the_metrics_page() {
    let rig = rig(false).await;
    let page = scrape(&rig).await;
    for name in [
        "fastwa_signal_cache_bytes",
        "fastwa_signal_cache_budget_bytes",
        "fastwa_signal_cache_hits_total",
        "fastwa_signal_cache_misses_total",
    ] {
        assert!(
            page.lines()
                .any(|line| line.starts_with(&format!("{name} "))),
            "{name}"
        );
    }
}

const OPERATIONS: &str = include_str!("../../docs/operations.md");

fn rules() -> Vec<&'static str> {
    ALERTS.split("      - alert: ").skip(1).collect()
}

fn slug(heading: &str) -> String {
    heading
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

#[test]
fn every_alert_names_a_runbook_heading_that_exists() {
    let headings: Vec<String> = OPERATIONS
        .lines()
        .filter(|line| line.starts_with('#'))
        .map(slug)
        .collect();
    for rule in rules() {
        let name = rule.lines().next().unwrap();
        let runbook = rule
            .lines()
            .find_map(|line| line.trim().strip_prefix("runbook: \"docs/operations.md#"))
            .unwrap_or_else(|| panic!("{name} has no runbook"));
        let anchor = runbook.trim_end_matches('"');
        assert!(
            headings.iter().any(|heading| heading == anchor),
            "{name}: {anchor}"
        );
    }
}

#[test]
fn every_alert_expression_is_balanced_and_has_a_severity() {
    for rule in rules() {
        let name = rule.lines().next().unwrap();
        let expression: String = rule
            .lines()
            .skip_while(|line| !line.trim_start().starts_with("expr:"))
            .skip(1)
            .take_while(|line| line.starts_with("          "))
            .collect::<Vec<_>>()
            .join(" ")
            + rule
                .lines()
                .find(|line| line.trim_start().starts_with("expr:"))
                .map_or("", |line| line.trim_start().trim_start_matches("expr:"));
        for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
            assert_eq!(
                expression.matches(open).count(),
                expression.matches(close).count(),
                "{name} has unbalanced {open}{close}"
            );
        }
        assert!(rule.contains("severity: "), "{name}");
    }
}

#[tokio::test]
async fn failed_sessions_sends_and_scrape_errors_are_labelled_on_the_page() {
    let rig = rig(false).await;
    let page = scrape(&rig).await;
    for line in [
        "fastwa_sessions_failed{reason=\"client_outdated\"} 0",
        "fastwa_session_failures_total{reason=\"client_outdated\"} 0",
        "fastwa_sends_total{kind=\"text\",outcome=\"refused\"} 0",
        "fastwa_scrape_errors_total{series=\"dead_letters\"} 0",
    ] {
        assert!(has_sample(&page, line), "{line}");
    }
}

#[tokio::test]
async fn every_family_on_the_page_is_described_in_the_operations_page() {
    let rig = rig(false).await;
    let page = scrape(&rig).await;
    let operations = include_str!("../../docs/operations.md");
    let mut families = 0;
    for line in page.lines().filter_map(|line| line.strip_prefix("# TYPE ")) {
        let name = line.split_whitespace().next().unwrap();
        families += 1;
        assert!(
            operations.contains(name),
            "{name} is not in docs/operations.md"
        );
    }
    assert!(families > 20, "{families}");
}
