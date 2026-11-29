use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use fastwa_core::port::ResourceUsage;
use std::fmt::{Display, Write};

use crate::access::session_counts;
use crate::error::ApiError;
use crate::state::AppState;
use crate::webhook_stats::{BUCKETS, Failure, WebhookStats};

const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";
const MILLIS: u64 = 1000;

#[derive(Clone)]
struct MetricsState {
    app: AppState,
    started_at_seconds: u64,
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
            &format!("fastwa_webhook_failures_total{{kind=\"{}\"}}", failure.name()),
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
    page.sample("fastwa_webhook_duration_seconds_sum", stats.duration_sum_seconds());
    page.sample("fastwa_webhook_duration_seconds_count", cumulative[BUCKETS.len()]);
}

pub fn router(state: AppState) -> Router {
    let started_at_seconds = state.clock.now_millis() / MILLIS;
    Router::new()
        .route("/metrics", get(scrape))
        .with_state(MetricsState {
            app: state,
            started_at_seconds,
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
    for (status, count) in session_counts(app).await? {
        page.sample(&format!("fastwa_sessions{{status=\"{status}\"}}"), count);
    }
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
    if let Ok(held) = app.store.dead_letter_count().await {
        page.gauge(
            "fastwa_webhook_dead_letters",
            "Dead-lettered events not yet replayed.",
            held,
        );
    }
    page.family(
        "fastwa_webhook_dead_total",
        "counter",
        "Events moved to the dead-letter table since this process started.",
    );
    page.sample("fastwa_webhook_dead_total", app.store.dead_letters_moved());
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
    webhook_series(&mut page, &app.webhook_stats);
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
    if let Ok(last) = app.store.last_backup_at().await {
        page.gauge(
            "fastwa_last_backup_timestamp_seconds",
            "When a backup was last served, 0 when never.",
            last.map_or(0, |at| at / MILLIS),
        );
    }
    if let Ok(usage) = app.capacity.refresh() {
        resource_series(&mut page, &usage);
    }
    let mut response = page.0.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}
