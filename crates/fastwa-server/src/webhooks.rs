use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fastwa_core::domain::SessionName;
use fastwa_core::events::hex;
use fastwa_core::port::{Clock, OutboxEntry, OutboxQueue, SessionStore, StoreError, UnixMillis};
use fastwa_core::sessions::Jitter;
use fastwa_core::sync::{locked, millis};
use fastwa_core::webhooks::{
    DELIVERED_KEPT, MAX_IN_FLIGHT, OUTBOX_CAP_BYTES, PRESENCE_EVENT, PRESENCE_MAX_AGE,
    RETRY_WINDOW, SESSION_BURST, SESSION_PER_SECOND, TokenBucket, retry_delay, sign,
};
use fastwa_store::Store;
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::DefaultConnector;

use crate::config::WebhookAllow;
use crate::webhook_stats::{Failure, WebhookStats};

const POLL: Duration = Duration::from_millis(200);
const COMPACT_EVERY: Duration = Duration::from_mins(1);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const STORE_RETRY: Duration = Duration::from_secs(5);
const TARGET_TTL: Duration = Duration::from_secs(5);
const HMAC_ALGORITHM: &str = "sha512";
const FILES_PATHS: [&str; 2] = ["/api/v1/files/", "/api/files/"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Delivered,
    Retry,
    DeadLetter,
}

#[derive(Debug)]
struct CheckedResolver {
    allow: WebhookAllow,
}

impl Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = DefaultResolver::default().resolve(uri, config, timeout)?;
        let mut checked = self.empty();
        for address in found.iter().filter(|a| self.allow.permits_address(**a)) {
            checked.push(*address);
        }
        if checked.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(checked)
        }
    }
}

struct Target {
    url: String,
    hmac_key: Option<String>,
    previous_hmac_key: Option<String>,
    metadata: Value,
    events: Option<Vec<String>>,
}

impl Target {
    fn subscribed(&self, event: &str) -> bool {
        self.events
            .as_ref()
            .is_none_or(|events| events.is_empty() || events.iter().any(|name| name == event))
    }
}

type CachedTarget = (Instant, u64, Option<Arc<Target>>);

fn classify(result: Result<u16, Failure>) -> (Outcome, Option<Failure>) {
    match result {
        Ok(200..=299) => (Outcome::Delivered, None),
        Ok(429) => (Outcome::Retry, Some(Failure::Status429)),
        Ok(400..=499) => (Outcome::DeadLetter, Some(Failure::Status4xx)),
        Ok(_) => (Outcome::Retry, Some(Failure::Status5xx)),
        Err(failure) => (Outcome::Retry, Some(failure)),
    }
}

fn failure_of(error: &ureq::Error) -> Failure {
    match error {
        ureq::Error::Timeout(_) => Failure::Timeout,
        ureq::Error::HostNotFound => Failure::ResolveRefused,
        _ => Failure::Connect,
    }
}

fn file_token(body: &str) -> Option<String> {
    let files_path = FILES_PATHS.iter().find(|path| body.contains(**path))?;
    let envelope: Value = serde_json::from_str(body).ok()?;
    let url = envelope["payload"]["media"]["url"].as_str()?;
    url.rsplit_once(files_path)
        .map(|(_, token)| token.to_owned())
}

fn request_id() -> String {
    let mut bytes = [0_u8; 16];
    let _ = getrandom::fill(&mut bytes);
    hex(&bytes)
}

fn post(
    agent: &ureq::Agent,
    url: &str,
    headers: Vec<(&'static str, String)>,
    body: &str,
) -> Result<u16, Failure> {
    let mut request = agent.post(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request
        .send(body)
        .map(|response| response.status().as_u16())
        .map_err(|error| failure_of(&error))
}

pub struct WebhookSender {
    store: Arc<Store>,
    queue: Arc<dyn OutboxQueue>,
    clock: Arc<dyn Clock>,
    jitter: Arc<dyn Jitter>,
    agent: ureq::Agent,
    slots: Arc<Semaphore>,
    in_flight: Mutex<HashMap<u64, bool>>,
    buckets: Mutex<HashMap<SessionName, TokenBucket>>,
    wake: Notify,
    file_lifetime: Option<Duration>,
    stats: Arc<WebhookStats>,
    targets: Mutex<HashMap<SessionName, CachedTarget>>,
    held_back: Mutex<HashMap<u64, UnixMillis>>,
    last_failure: Mutex<HashMap<SessionName, Option<Failure>>>,
}

impl WebhookSender {
    #[must_use]
    pub fn new(
        store: Arc<Store>,
        clock: Arc<dyn Clock>,
        jitter: Arc<dyn Jitter>,
        allow: WebhookAllow,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .build();
        Self {
            queue: store.clone(),
            store,
            clock,
            jitter,
            agent: ureq::Agent::with_parts(
                config,
                DefaultConnector::default(),
                CheckedResolver { allow },
            ),
            slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            in_flight: Mutex::default(),
            buckets: Mutex::default(),
            wake: Notify::new(),
            file_lifetime: None,
            stats: Arc::default(),
            targets: Mutex::default(),
            held_back: Mutex::default(),
            last_failure: Mutex::default(),
        }
    }

    #[must_use]
    pub fn with_queue(mut self, queue: Arc<dyn OutboxQueue>) -> Self {
        self.queue = queue;
        self
    }

    #[must_use]
    pub fn stats(&self) -> &Arc<WebhookStats> {
        &self.stats
    }

    #[must_use]
    pub fn with_stats(mut self, stats: Arc<WebhookStats>) -> Self {
        self.stats = stats;
        self
    }

    #[must_use]
    pub fn with_file_lifetime(mut self, lifetime: Duration) -> Self {
        self.file_lifetime = Some(lifetime);
        self
    }

    async fn shorten_file(&self, entry: &OutboxEntry, now: UnixMillis) {
        let Some(lifetime) = self.file_lifetime else {
            return;
        };
        let Some(token) = file_token(entry.event.body.expose()) else {
            return;
        };
        let _ = self
            .store
            .shorten_inbound_file(&token, now.saturating_add(millis(lifetime)))
            .await;
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub async fn run(self: Arc<Self>) {
        let mut next_compaction = self.clock.now_millis();
        loop {
            locked(&self.in_flight).retain(|_, finished| !*finished);
            let now = self.clock.now_millis();
            if now >= next_compaction {
                let _ = self
                    .queue
                    .compact(now.saturating_sub(millis(DELIVERED_KEPT)), OUTBOX_CAP_BYTES)
                    .await;
                next_compaction = now.saturating_add(millis(COMPACT_EVERY));
            }
            let launched = self.poll(now).await;
            if launched == 0 {
                let elapsed = Duration::from_millis(self.clock.now_millis().saturating_sub(now));
                if let Some(remaining) = POLL.checked_sub(elapsed) {
                    tokio::select! {
                        () = self.wake.notified() => {}
                        () = self.clock.sleep(remaining) => {}
                    }
                }
            }
        }
    }

    async fn poll(self: &Arc<Self>, now: UnixMillis) -> usize {
        let free = self.slots.available_permits();
        if free == 0 {
            return 0;
        }
        let mut in_flight: Vec<u64> = locked(&self.in_flight).keys().copied().collect();
        {
            let mut held_back = locked(&self.held_back);
            held_back.retain(|_, until| *until > now);
            in_flight.extend(held_back.keys().copied());
        }
        match self.queue.due_excluding(now, free, free, &in_flight).await {
            Ok(entries) => self.launch(entries, now),
            Err(error) => {
                tracing::error!(%error, "the outbox cannot be read");
                0
            }
        }
    }

    fn launch(self: &Arc<Self>, entries: Vec<OutboxEntry>, now: UnixMillis) -> usize {
        let mut lanes: Vec<Vec<OutboxEntry>> = Vec::new();
        {
            let in_flight = locked(&self.in_flight);
            let mut index: HashMap<SessionName, usize> = HashMap::new();
            for entry in entries
                .into_iter()
                .filter(|entry| !in_flight.contains_key(&entry.id))
            {
                let lane = *index.entry(entry.event.session.clone()).or_insert_with(|| {
                    lanes.push(Vec::new());
                    lanes.len() - 1
                });
                lanes[lane].push(entry);
            }
        }
        let mut launched = 0;
        let mut round = 0;
        loop {
            let mut any = false;
            for lane in &mut lanes {
                if round >= lane.len() {
                    continue;
                }
                any = true;
                let Ok(permit) = Arc::clone(&self.slots).try_acquire_owned() else {
                    return launched;
                };
                let entry = lane[round].clone();
                if !self.take_token(&entry.event.session, now) {
                    lane.truncate(round);
                    continue;
                }
                locked(&self.in_flight).insert(entry.id, false);
                let sender = Arc::clone(self);
                tokio::spawn(async move {
                    sender.deliver(&entry).await;
                    locked(&sender.in_flight).insert(entry.id, true);
                    drop(permit);
                    sender.wake();
                });
                launched += 1;
            }
            if !any {
                return launched;
            }
            round += 1;
        }
    }

    fn take_token(&self, session: &SessionName, now: UnixMillis) -> bool {
        locked(&self.buckets)
            .entry(session.clone())
            .or_insert_with(|| TokenBucket::new(SESSION_BURST, SESSION_PER_SECOND, now))
            .try_take(now)
    }

    async fn target(&self, session: &SessionName) -> Result<Option<Arc<Target>>, StoreError> {
        let generation = self.store.settings_generation();
        if let Some((at, seen, found)) = locked(&self.targets).get(session)
            && at.elapsed() < TARGET_TTL
            && *seen == generation
        {
            return Ok(found.clone());
        }
        let network = self.store.session_network(session)?;
        let record = SessionStore::get(&*self.store, session).await?;
        let found = match (network, record) {
            (Some(network), Some(record)) => network.webhook_url.map(|url| {
                let config: Value = serde_json::from_str(&record.config).unwrap_or(Value::Null);
                Arc::new(Target {
                    url,
                    hmac_key: network.webhook_hmac_key.map(|key| key.expose().to_owned()),
                    previous_hmac_key: network
                        .webhook_hmac_previous
                        .map(|key| key.expose().to_owned()),
                    metadata: config["metadata"].clone(),
                    events: config["webhooks"][0]["events"].as_array().map(|events| {
                        events
                            .iter()
                            .filter_map(|name| name.as_str().map(str::to_owned))
                            .collect()
                    }),
                })
            }),
            _ => None,
        };
        let overlapping = found
            .as_ref()
            .is_some_and(|target| target.previous_hmac_key.is_some());
        if !overlapping {
            locked(&self.targets)
                .insert(session.clone(), (Instant::now(), generation, found.clone()));
        }
        Ok(found)
    }

    fn store_failed(&self, entry: &OutboxEntry, error: &StoreError) {
        self.stats.store_error();
        tracing::warn!(%error, event_id = %entry.event.key, "the outbox could not be updated");
    }

    fn defer(&self, entry: &OutboxEntry, until: UnixMillis, result: Result<(), StoreError>) {
        if let Err(error) = result {
            self.store_failed(entry, &error);
            locked(&self.held_back).insert(entry.id, until);
        }
    }

    fn note_failure(&self, entry: &OutboxEntry, failure: Option<Failure>) {
        let previous = locked(&self.last_failure).insert(entry.event.session.clone(), failure);
        if previous.flatten() == failure {
            return;
        }
        if let Some(kind) = failure {
            tracing::warn!(
                session = %entry.event.session,
                event_id = %entry.event.key,
                attempt = entry.attempts.saturating_add(1),
                kind = kind.name(),
                "webhook delivery is failing"
            );
        } else {
            tracing::info!(session = %entry.event.session, "webhook delivery recovered");
        }
    }

    fn hold_back(&self, entry: &OutboxEntry) {
        let until = self.clock.now_millis().saturating_add(millis(STORE_RETRY));
        locked(&self.held_back).insert(entry.id, until);
    }

    async fn dead(&self, entry: &OutboxEntry) {
        self.stats.dead_lettered();
        if let Err(error) = self.queue.dead_letter(entry.id).await {
            self.store_failed(entry, &error);
            self.hold_back(entry);
        }
    }

    async fn deliver(&self, entry: &OutboxEntry) {
        let now = self.clock.now_millis();
        let age = now.saturating_sub(entry.enqueued_at);
        if age >= millis(RETRY_WINDOW) {
            self.dead(entry).await;
            return;
        }
        if entry.event.event == PRESENCE_EVENT && age >= millis(PRESENCE_MAX_AGE) {
            self.stats.presence_dropped();
            if let Err(error) = self.queue.delivered(entry.id, now).await {
                self.store_failed(entry, &error);
                self.hold_back(entry);
            }
            return;
        }
        let target = match self.target(&entry.event.session).await {
            Err(error) => {
                self.store_failed(entry, &error);
                let at = now.saturating_add(millis(STORE_RETRY));
                self.defer(entry, at, self.queue.retry_at(entry.id, at).await);
                return;
            }
            Ok(target) => target.filter(|target| target.subscribed(&entry.event.event)),
        };
        let mut status = None;
        let (outcome, failure) = match target {
            None => (Outcome::Delivered, None),
            Some(target) => {
                let started = Instant::now();
                let result = self.send(entry, &target, now).await;
                self.stats.observe(started.elapsed());
                status = result.as_ref().ok().copied();
                classify(result)
            }
        };
        if let Some(failure) = failure {
            self.stats.failed(failure);
            if let Err(error) = self
                .store
                .record_delivery_failure(entry.id, status, failure.name())
                .await
            {
                self.store_failed(entry, &StoreError::from(error));
            }
        }
        self.note_failure(entry, failure);
        match outcome {
            Outcome::Delivered => {
                self.shorten_file(entry, now).await;
                self.stats.delivered();
                if let Err(error) = self.queue.delivered(entry.id, now).await {
                    self.store_failed(entry, &error);
                    self.hold_back(entry);
                }
            }
            Outcome::DeadLetter => self.dead(entry).await,
            Outcome::Retry => {
                let delay = retry_delay(entry.attempts.saturating_add(1), self.jitter.fraction());
                let at = now.saturating_add(millis(delay));
                if at.saturating_sub(entry.enqueued_at) >= millis(RETRY_WINDOW) {
                    self.dead(entry).await;
                } else {
                    self.stats.retried();
                    self.defer(entry, at, self.queue.retry_at(entry.id, at).await);
                }
            }
        }
    }

    async fn send(
        &self,
        entry: &OutboxEntry,
        target: &Target,
        now: UnixMillis,
    ) -> Result<u16, Failure> {
        let mut envelope: Value =
            serde_json::from_str(entry.event.body.expose()).map_err(|_| Failure::BadBody)?;
        envelope["sentAt"] = json!(now);
        if target
            .metadata
            .as_object()
            .is_some_and(|map| !map.is_empty())
        {
            envelope["metadata"] = target.metadata.clone();
        }
        let body = envelope.to_string();
        let mut headers = vec![
            ("Content-Type", "application/json".to_owned()),
            ("X-Webhook-Request-Id", request_id()),
            ("X-Webhook-Timestamp", now.to_string()),
        ];
        if let Some(key) = &target.hmac_key {
            headers.push(("X-Webhook-Hmac", sign(key, body.as_bytes())));
            headers.push(("X-Webhook-Hmac-Algorithm", HMAC_ALGORITHM.to_owned()));
        }
        if let Some(key) = &target.previous_hmac_key {
            headers.push(("X-Webhook-Hmac-Previous", sign(key, body.as_bytes())));
        }
        let agent = self.agent.clone();
        let url = target.url.clone();
        tokio::task::spawn_blocking(move || post(&agent, &url, headers, &body))
            .await
            .map_err(|_| Failure::Connect)?
    }
}
