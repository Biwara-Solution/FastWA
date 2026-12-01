use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use fastwa_core::messages::{SEND_BUCKETS, SEND_KINDS, SEND_OUTCOMES};
use fastwa_core::port::{FailureReason, ResourceUsage};
use std::collections::BTreeMap;
use std::fmt::{Display, Write};
use std::sync::{Arc, Mutex, PoisonError};

use crate::access::session_counts;
use crate::error::ApiError;
use crate::state::AppState;
use crate::webhook_stats::{BUCKETS, Failure, WebhookStats};

const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
const MILLIS: u64 = 1000;

#[derive(Default)]
struct Remembered {
    values: BTreeMap<&'static str, u64>,
    errors: BTreeMap<&'static str, u64>,
}

#[derive(Clone)]
struct MetricsState {
    app: AppState,
    started_at_seconds: u64,
    remembered: Arc<Mutex<Remembered>>,
    last_usage: Arc<Mutex<Option<ResourceUsage>>>,
}

const READ_SERIES: [&str; 4] = ["dead_letters", "last_backup", "resources", "sessions"];
const STATUS_SERIES: [&str; 5] = ["STOPPED", "STARTING", "SCAN_QR_CODE", "WORKING", "FAILED"];

fn remember(state: &MetricsState, series: &'static str, fresh: Option<u64>) -> u64 {
    let mut memory = state
        .remembered
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(value) = fresh {
        memory.values.insert(series, value);
        return value;
    }
    memory.values.get(series).copied().unwrap_or(0)
}

fn settled(state: &MetricsState, series: &'static str, fresh: Option<u64>) -> u64 {
    if fresh.is_none() {
        *state
            .remembered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .errors
            .entry(series)
            .or_default() += 1;
    }
    remember(state, series, fresh)
}

struct Page(String);

impl Page {
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    fn sample(&mut self, name: &str, value: impl Display) {
        let _ = writeln!(self.0, "{name} {value}");
    }

    fn gauge(&mut self, name: &str, help: &str, value: impl Display) {
        self.family(name, "gauge", help);
        self.sample(name, value);
    }
}

fn session_failure_series(page: &mut Page, app: &AppState) {
    page.family(
        "fastwa_sessions_failed",
        "gauge",
        "Sessions now FAILED, by reason.",
    );
    let now = app.sessions.failed_by_reason();
    page.family(
        "fastwa_session_failures_total",
        "counter",
        "Transitions to FAILED since the process started, by reason.",
    );
    let total = app.sessions.failure_counts();
    for (index, reason) in FailureReason::ALL.iter().enumerate() {
        let name = reason.name();
        page.sample(
            &format!("fastwa_sessions_failed{{reason=\"{name}\"}}"),
            now[index],
        );
        page.sample(
            &format!("fastwa_session_failures_total{{reason=\"{name}\"}}"),
            total[index],
        );
    }
}

fn send_series(page: &mut Page, app: &AppState) {
    let stats = app.messages.stats();
    page.family(
        "fastwa_sends_total",
        "counter",
        "Outbound messages handed to WhatsApp, by kind and outcome.",
    );
    for (kind, kind_name) in SEND_KINDS.iter().enumerate() {
        for (outcome, outcome_name) in SEND_OUTCOMES.iter().enumerate() {
            page.sample(
                &format!("fastwa_sends_total{{kind=\"{kind_name}\",outcome=\"{outcome_name}\"}}"),
                stats.count(kind, outcome),
            );
        }
    }
    page.family(
        "fastwa_send_duration_seconds",
        "histogram",
        "Time from accepting a send to WhatsApp's answer.",
    );
    let cumulative = stats.cumulative_buckets();
    for (bound, count) in SEND_BUCKETS.iter().zip(cumulative) {
        page.sample(
            &format!("fastwa_send_duration_seconds_bucket{{le=\"{bound}\"}}"),
            count,
        );
    }
    page.sample(
        "fastwa_send_duration_seconds_bucket{le=\"+Inf\"}",
        cumulative[SEND_BUCKETS.len()],
    );
    page.sample(
        "fastwa_send_duration_seconds_sum",
        stats.duration_sum_seconds(),
    );
    page.sample(
        "fastwa_send_duration_seconds_count",
        cumulative[SEND_BUCKETS.len()],
    );
}

fn webhook_series(page: &mut Page, stats: &WebhookStats) {
    page.family(
        "fastwa_webhook_attempts_total",
        "counter",
        "Webhook deliveries settled, by outcome.",
    );
    for (outcome, count) in stats.attempts() {
        page.sample(
            &format!("fastwa_webhook_attempts_total{{outcome=\"{outcome}\"}}"),
            count,
        );
    }
    page.family(
        "fastwa_webhook_failures_total",
        "counter",
        "Failed webhook attempts, by kind.",
    );
    for failure in Failure::ALL {
        page.sample(
            &format!(
                "fastwa_webhook_failures_total{{kind=\"{}\"}}",
                failure.name()
            ),
            stats.failure_count(failure),
        );
    }
    page.family(
        "fastwa_webhook_store_errors_total",
        "counter",
        "Outbox updates the webhook sender could not write.",
    );
    page.sample("fastwa_webhook_store_errors_total", stats.store_errors());
    page.family(
        "fastwa_webhook_presence_dropped_total",
        "counter",
        "Presence events dropped for being older than 30 seconds.",
    );
    page.sample(
        "fastwa_webhook_presence_dropped_total",
        stats.presence_dropped_count(),
    );
    page.family(
        "fastwa_webhook_duration_seconds",
        "histogram",
        "Time a webhook request took.",
    );
    let cumulative = stats.cumulative_buckets();
    for (bound, count) in BUCKETS.iter().zip(cumulative) {
        page.sample(
            &format!("fastwa_webhook_duration_seconds_bucket{{le=\"{bound}\"}}"),
            count,
        );
    }
    page.sample(
        "fastwa_webhook_duration_seconds_bucket{le=\"+Inf\"}",
        cumulative[BUCKETS.len()],
    );
    page.sample(
        "fastwa_webhook_duration_seconds_sum",
        stats.duration_sum_seconds(),
    );
    page.sample(
        "fastwa_webhook_duration_seconds_count",
        cumulative[BUCKETS.len()],
    );
}

pub fn router(state: AppState) -> Router {
    let started_at_seconds = state.clock.now_millis() / MILLIS;
    Router::new()
        .route("/metrics", get(scrape))
        .with_state(MetricsState {
            app: state,
            started_at_seconds,
            remembered: Arc::default(),
            last_usage: Arc::default(),
        })
}

fn resource_series(page: &mut Page, usage: &ResourceUsage) {
    for (name, help, value) in [
        (
            "fastwa_rss_bytes",
            "Resident memory of the process.",
            usage.rss_bytes,
        ),
        (
            "fastwa_memory_used_bytes",
            "Memory in use against the container limit.",
            usage.memory_used_bytes,
        ),
        (
            "fastwa_memory_limit_bytes",
            "The container memory limit.",
            usage.memory_limit_bytes,
        ),
        (
            "fastwa_disk_used_bytes",
            "Bytes used on the data volume.",
            usage.disk_used_bytes,
        ),
        (
            "fastwa_disk_total_bytes",
            "Size of the data volume.",
            usage.disk_total_bytes,
        ),
    ] {
        page.gauge(name, help, value);
    }
}

fn outbox_series(page: &mut Page, app: &AppState, now_millis: u64) {
    let outbox = app.store.outbox_stats();
    page.gauge(
        "fastwa_outbox_pending",
        "Events waiting for delivery.",
        outbox.pending,
    );
    let age = outbox
        .oldest_pending_at
        .map_or(0, |at| now_millis.saturating_sub(at) / MILLIS);
    page.gauge(
        "fastwa_outbox_oldest_pending_seconds",
        "Age of the oldest event waiting for delivery, 0 when none waits.",
        age,
    );
}

fn cache_series(page: &mut Page, app: &AppState) {
    let cache = app.store.signal_cache_stats();
    page.gauge(
        "fastwa_signal_cache_bytes",
        "Bytes the Signal key cache holds.",
        cache.used,
    );
    page.gauge(
        "fastwa_signal_cache_budget_bytes",
        "Bytes the Signal key cache may hold.",
        cache.budget,
    );
    page.family(
        "fastwa_signal_cache_hits_total",
        "counter",
        "Signal key reads served from the cache.",
    );
    page.sample("fastwa_signal_cache_hits_total", cache.hits);
    page.family(
        "fastwa_signal_cache_misses_total",
        "counter",
        "Signal key reads that went to SQLite.",
    );
    page.sample("fastwa_signal_cache_misses_total", cache.misses);
}

fn store_series(page: &mut Page, app: &AppState) {
    page.family(
        "fastwa_store_commits_total",
        "counter",
        "Group commits the store writer has made.",
    );
    page.sample("fastwa_store_commits_total", app.store.commit_count());
    page.gauge(
        "fastwa_outbox_bytes",
        "Bytes the outbox holds, sealed bodies plus 256 a row.",
        app.store.outbox_bytes(),
    );
    page.family(
        "fastwa_outbox_undecodable_total",
        "counter",
        "Outbox rows that could not be opened and moved to the dead letters.",
    );
    page.sample(
        "fastwa_outbox_undecodable_total",
        app.store.outbox_undecodable(),
    );
    page.family(
        "fastwa_outbox_commit_failed_total",
        "counter",
        "Failed attempts to queue an event from a session loop.",
    );
    page.sample(
        "fastwa_outbox_commit_failed_total",
        app.sessions.queue_failures(),
    );
}

fn resources_page(state: &MetricsState, page: &mut Page) {
    if let Ok(usage) = state.app.capacity.refresh() {
        settled(state, "resources", Some(0));
        *state
            .last_usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(usage);
        resource_series(page, &usage);
        return;
    }
    settled(state, "resources", None);
    if let Some(usage) = *state
        .last_usage
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
    {
        resource_series(page, &usage);
    }
}

async fn scrape(State(state): State<MetricsState>) -> Result<Response, ApiError> {
    let app = &state.app;
    let now_millis = app.clock.now_millis();
    let mut page = Page(String::new());
    page.gauge(
        "fastwa_sealed",
        "1 while the store waits for the master key.",
        u8::from(app.store.is_sealed()),
    );
    page.gauge(
        "fastwa_accepting",
        "1 while the worker takes new sessions.",
        u8::from(app.capacity.accepting()),
    );
    page.gauge(
        "fastwa_time_seconds",
        "The worker's wall clock, for drift checks.",
        now_millis / MILLIS,
    );
    page.gauge(
        "fastwa_start_time_seconds",
        "When this process started.",
        state.started_at_seconds,
    );
    page.family("fastwa_sessions", "gauge", "Sessions by status.");
    let counts = session_counts(app).await.ok();
    settled(&state, "sessions", counts.as_ref().map(|_| 0));
    for status in STATUS_SERIES {
        let fresh = counts
            .as_ref()
            .map(|counts| counts.get(status).copied().unwrap_or(0));
        let count = remember(&state, status, fresh);
        page.sample(&format!("fastwa_sessions{{status=\"{status}\"}}"), count);
    }
    outbox_series(&mut page, app, now_millis);
    let held = settled(
        &state,
        "dead_letters",
        app.store.dead_letter_count().await.ok(),
    );
    page.gauge(
        "fastwa_webhook_dead_letters",
        "Dead-lettered events not yet replayed.",
        held,
    );
    page.family(
        "fastwa_webhook_dead_total",
        "counter",
        "Events moved to the dead-letter table since this process started.",
    );
    page.sample("fastwa_webhook_dead_total", app.store.dead_letters_moved());
    cache_series(&mut page, app);
    webhook_series(&mut page, &app.webhook_stats);
    session_failure_series(&mut page, app);
    send_series(&mut page, app);
    store_series(&mut page, app);
    let last = settled(
        &state,
        "last_backup",
        app.store
            .last_backup_at()
            .await
            .ok()
            .map(|at| at.map_or(0, |at| at / MILLIS)),
    );
    page.gauge(
        "fastwa_last_backup_timestamp_seconds",
        "When a backup was last served, 0 when never.",
        last,
    );
    resources_page(&state, &mut page);
    page.family(
        "fastwa_scrape_errors_total",
        "counter",
        "Series this page could not read and filled from the last good value.",
    );
    {
        let memory = state
            .remembered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for series in READ_SERIES {
            page.sample(
                &format!("fastwa_scrape_errors_total{{series=\"{series}\"}}"),
                memory.errors.get(series).copied().unwrap_or(0),
            );
        }
    }
    let mut response = page.0.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}
