use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use fastwa_core::sync::locked;
use fastwa_store::ApiKeyInfo;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::ApiError;
use crate::scopes::authorize;
use crate::state::AppState;

pub const UNSEAL_PATH: &str = "/api/v1/unseal";
pub const PUBLIC_PATHS: [&str; 3] = ["/ping", "/healthz", "/readyz"];
const KEY_HEADER: &str = "x-api-key";
const VERIFIED_KEY_TTL: Duration = Duration::from_secs(30);
const VERIFIED_KEY_CAPACITY: usize = 1024;
const PEER_FAILURE_LIMIT: u32 = 10;
const PEER_FAILURE_WINDOW: Duration = Duration::from_secs(60);
const PEER_CAPACITY: usize = 4096;
const DEFAULT_SEND_RATE: u32 = 5;
const DEFAULT_SEND_BURST: u32 = 20;

type Digest256 = [u8; 32];

struct Bucket {
    tokens: f64,
    refilled: Instant,
}

struct Failures {
    count: u32,
    since: Instant,
}

pub struct AuthState {
    generation: AtomicU64,
    failures: Mutex<HashMap<IpAddr, Failures>>,
    verified: Mutex<HashMap<Digest256, (ApiKeyInfo, Instant)>>,
    buckets: Mutex<HashMap<String, Bucket>>,
    rate_per_second: f64,
    burst: f64,
    send_rate: f64,
    send_burst: f64,
}

fn digest(token: &str) -> Digest256 {
    Sha256::digest(token.as_bytes()).into()
}

impl AuthState {
    #[must_use]
    pub fn new(rate_per_second: u32, burst: u32) -> Self {
        Self {
            generation: AtomicU64::new(0),
            failures: Mutex::new(HashMap::new()),
            verified: Mutex::new(HashMap::new()),
            buckets: Mutex::new(HashMap::new()),
            rate_per_second: f64::from(rate_per_second),
            burst: f64::from(burst),
            send_rate: f64::from(DEFAULT_SEND_RATE),
            send_burst: f64::from(DEFAULT_SEND_BURST),
        }
    }

    #[must_use]
    pub fn with_send_limit(mut self, rate_per_second: u32, burst: u32) -> Self {
        self.send_rate = f64::from(rate_per_second);
        self.send_burst = f64::from(burst);
        self
    }

    pub fn verified(&self, token: &str) -> Option<ApiKeyInfo> {
        let key = digest(token);
        let mut verified = locked(&self.verified);
        match verified.get(&key) {
            Some((info, at)) if at.elapsed() < VERIFIED_KEY_TTL => Some(info.clone()),
            Some(_) => {
                verified.remove(&key);
                None
            }
            None => None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn remember(&self, token: &str, info: &ApiKeyInfo, generation: u64) {
        if info.previous_until.is_some() {
            return;
        }
        let mut verified = locked(&self.verified);
        if self.generation() != generation {
            return;
        }
        if verified.len() >= VERIFIED_KEY_CAPACITY {
            verified.retain(|_, (_, at)| at.elapsed() < VERIFIED_KEY_TTL);
        }
        if verified.len() < VERIFIED_KEY_CAPACITY {
            verified.insert(digest(token), (info.clone(), Instant::now()));
        }
    }

    pub fn forget(&self, key_id: &str) {
        let mut verified = locked(&self.verified);
        self.generation.fetch_add(1, Ordering::SeqCst);
        verified.retain(|_, (info, _)| info.id != key_id);
        drop(verified);
        let prefix = format!("{key_id}\0");
        locked(&self.buckets).retain(|name, _| name != key_id && !name.starts_with(&prefix));
    }

    fn peer_wait(&self, peer: IpAddr) -> Option<Duration> {
        let failures = locked(&self.failures);
        let entry = failures.get(&peer)?;
        let remaining = PEER_FAILURE_WINDOW.checked_sub(entry.since.elapsed())?;
        (entry.count >= PEER_FAILURE_LIMIT).then_some(remaining)
    }

    pub fn tracked_peers(&self) -> usize {
        locked(&self.failures).len()
    }

    pub fn record_failure(&self, peer: IpAddr) {
        let mut failures = locked(&self.failures);
        if failures.len() >= PEER_CAPACITY {
            failures.retain(|_, entry| entry.since.elapsed() < PEER_FAILURE_WINDOW);
            if failures.len() >= PEER_CAPACITY && !failures.contains_key(&peer) {
                return;
            }
        }
        let entry = failures.entry(peer).or_insert(Failures {
            count: 0,
            since: Instant::now(),
        });
        if entry.since.elapsed() >= PEER_FAILURE_WINDOW {
            *entry = Failures {
                count: 0,
                since: Instant::now(),
            };
        }
        entry.count += 1;
    }

    fn take_token(&self, key_id: &str) -> Result<(), Duration> {
        self.draw(key_id, self.rate_per_second, self.burst)
    }

    pub fn take_send_token(&self, key_id: &str, session: &str) -> Result<(), Duration> {
        self.draw(
            &format!("{key_id}\0send\0{session}"),
            self.send_rate,
            self.send_burst,
        )
    }

    fn draw(&self, name: &str, rate_per_second: f64, burst: f64) -> Result<(), Duration> {
        let now = Instant::now();
        let mut buckets = locked(&self.buckets);
        let bucket = buckets.entry(name.to_owned()).or_insert(Bucket {
            tokens: burst,
            refilled: now,
        });
        let earned = now.duration_since(bucket.refilled).as_secs_f64() * rate_per_second;
        bucket.tokens = (bucket.tokens + earned).min(burst);
        bucket.refilled = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            return Ok(());
        }
        let wait = (1.0 - bucket.tokens) / rate_per_second;
        Err(Duration::from_secs_f64(wait.ceil().max(1.0)))
    }
}

async fn verify(state: &AppState, token: &str) -> Result<Option<ApiKeyInfo>, ApiError> {
    if let Some(info) = state.auth.verified(token) {
        return Ok(Some(info));
    }
    let generation = state.auth.generation();
    let info = state.store.verify_api_key(token).await?;
    if let Some(info) = &info {
        state.auth.remember(token, info, generation);
    }
    Ok(info)
}

pub async fn require_key(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let path = request.uri().path().to_owned();
    if PUBLIC_PATHS.contains(&path.as_str()) {
        return Ok(next.run(request).await);
    }
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0.ip());
    if let Some(wait) = peer.and_then(|peer| state.auth.peer_wait(peer)) {
        return Err(ApiError::RateLimited(wait));
    }
    let token = request
        .headers()
        .get(KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(|value| Zeroizing::new(value.to_owned()));
    let verified = match &token {
        Some(token) => verify(&state, token).await?,
        None => None,
    };
    let Some(info) = verified else {
        if let Some(peer) = peer {
            state.auth.record_failure(peer);
        }
        return Err(ApiError::Unauthorized);
    };
    state
        .auth
        .take_token(&info.id)
        .map_err(ApiError::RateLimited)?;
    if state.store.is_sealed() && path != UNSEAL_PATH {
        return Err(ApiError::Sealed);
    }
    let mut request = authorize(&state, &info, request).await?;
    request.extensions_mut().insert(info);
    Ok(next.run(request).await)
}
