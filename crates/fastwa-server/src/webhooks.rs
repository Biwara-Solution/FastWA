use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fastwa_core::domain::SessionName;
use fastwa_core::events::hex;
use fastwa_core::port::{Clock, Outbox, OutboxEntry, SessionStore, UnixMillis};
use fastwa_core::sessions::Jitter;
use fastwa_core::webhooks::{
    DELIVERED_KEPT, MAX_IN_FLIGHT, OUTBOX_CAP_BYTES, RETRY_WINDOW, SESSION_BURST,
    SESSION_PER_SECOND, TokenBucket, retry_delay, sign,
};
use fastwa_store::Store;
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::DefaultConnector;

use crate::config::WebhookAllow;

const POLL: Duration = Duration::from_millis(200);
const COMPACT_EVERY: Duration = Duration::from_mins(1);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const STORE_RETRY: Duration = Duration::from_secs(5);
const HMAC_ALGORITHM: &str = "sha512";
const FILES_PATH: &str = "/api/files/";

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
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(duration: Duration) -> UnixMillis {
    UnixMillis::try_from(duration.as_millis()).unwrap_or(UnixMillis::MAX)
}

fn classify(status: Option<u16>) -> Outcome {
    match status {
        Some(200..=299) => Outcome::Delivered,
        Some(400..=499) if status != Some(429) => Outcome::DeadLetter,
        _ => Outcome::Retry,
    }
}

fn file_token(body: &str) -> Option<String> {
    if !body.contains(FILES_PATH) {
        return None;
    }
    let envelope: Value = serde_json::from_str(body).ok()?;
    let url = envelope["payload"]["media"]["url"].as_str()?;
    url.rsplit_once(FILES_PATH)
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
) -> Option<u16> {
    let mut request = agent.post(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request
        .send(body)
        .ok()
        .map(|response| response.status().as_u16())
}

pub struct WebhookSender {
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
    jitter: Arc<dyn Jitter>,
    agent: ureq::Agent,
    slots: Arc<Semaphore>,
    in_flight: Mutex<HashMap<u64, bool>>,
    buckets: Mutex<HashMap<SessionName, TokenBucket>>,
    wake: Notify,
    file_lifetime: Option<Duration>,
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
        }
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
                    .store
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
        let in_flight: Vec<u64> = locked(&self.in_flight).keys().copied().collect();
        match self.store.due_for(now, free, free, &in_flight).await {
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

    async fn target(&self, entry: &OutboxEntry) -> Result<Option<Target>, ()> {
        let session = &entry.event.session;
        let network = self.store.session_network(session).map_err(|_| ())?;
        let record = SessionStore::get(&*self.store, session)
            .await
            .map_err(|_| ())?;
        let (Some(network), Some(record)) = (network, record) else {
            return Ok(None);
        };
        let Some(url) = network.webhook_url else {
            return Ok(None);
        };
        let config: Value = serde_json::from_str(&record.config).unwrap_or(Value::Null);
        let subscribed = config["webhooks"][0]["events"]
            .as_array()
            .is_none_or(|events| {
                events.is_empty() || events.iter().any(|name| name == entry.event.event.as_str())
            });
        if !subscribed {
            return Ok(None);
        }
        Ok(Some(Target {
            url,
            hmac_key: network.webhook_hmac_key.map(|key| key.expose().to_owned()),
            previous_hmac_key: network
                .webhook_hmac_previous
                .map(|key| key.expose().to_owned()),
            metadata: config["metadata"].clone(),
        }))
    }

    async fn deliver(&self, entry: &OutboxEntry) {
        let now = self.clock.now_millis();
        if now.saturating_sub(entry.enqueued_at) >= millis(RETRY_WINDOW) {
            let _ = self.store.dead_letter(entry.id).await;
            return;
        }
        let outcome = match self.target(entry).await {
            Err(()) => {
                let _ = self
                    .store
                    .retry_at(entry.id, now.saturating_add(millis(STORE_RETRY)))
                    .await;
                return;
            }
            Ok(None) => Outcome::Delivered,
            Ok(Some(target)) => classify(self.send(entry, &target, now).await),
        };
        let _ = match outcome {
            Outcome::Delivered => {
                self.shorten_file(entry, now).await;
                self.store.delivered(entry.id, now).await
            }
            Outcome::DeadLetter => self.store.dead_letter(entry.id).await,
            Outcome::Retry => {
                let delay = retry_delay(entry.attempts.saturating_add(1), self.jitter.fraction());
                let at = now.saturating_add(millis(delay));
                if at.saturating_sub(entry.enqueued_at) >= millis(RETRY_WINDOW) {
                    self.store.dead_letter(entry.id).await
                } else {
                    self.store.retry_at(entry.id, at).await
                }
            }
        };
    }

    async fn send(&self, entry: &OutboxEntry, target: &Target, now: UnixMillis) -> Option<u16> {
        let mut envelope: Value = serde_json::from_str(entry.event.body.expose()).ok()?;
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
            .ok()
            .flatten()
    }
}
