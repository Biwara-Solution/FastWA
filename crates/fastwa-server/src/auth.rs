use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use fastwa_store::{ADMIN_SCOPE, ApiKeyInfo};

use crate::backup::{BACKUP_PATH, BACKUP_SCOPE};
use crate::error::ApiError;
use crate::state::AppState;

pub const UNSEAL_PATH: &str = "/api/v2/unseal";
const PUBLIC_PATHS: [&str; 3] = ["/ping", "/healthz", "/readyz"];
const KEY_HEADER: &str = "x-api-key";
const VERIFIED_KEY_TTL: Duration = Duration::from_secs(30);
const VERIFIED_KEY_CAPACITY: usize = 1024;

struct Bucket {
    tokens: f64,
    refilled: Instant,
}

pub struct AuthState {
    verified: Mutex<HashMap<String, (ApiKeyInfo, Instant)>>,
    buckets: Mutex<HashMap<String, Bucket>>,
    rate_per_second: f64,
    burst: f64,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AuthState {
    #[must_use]
    pub fn new(rate_per_second: u32, burst: u32) -> Self {
        Self {
            verified: Mutex::new(HashMap::new()),
            buckets: Mutex::new(HashMap::new()),
            rate_per_second: f64::from(rate_per_second),
            burst: f64::from(burst),
        }
    }

    fn verified(&self, token: &str) -> Option<ApiKeyInfo> {
        let mut verified = locked(&self.verified);
        match verified.get(token) {
            Some((info, at)) if at.elapsed() < VERIFIED_KEY_TTL => Some(info.clone()),
            Some(_) => {
                verified.remove(token);
                None
            }
            None => None,
        }
    }

    fn remember(&self, token: &str, info: &ApiKeyInfo) {
        let mut verified = locked(&self.verified);
        if verified.len() >= VERIFIED_KEY_CAPACITY {
            verified.retain(|_, (_, at)| at.elapsed() < VERIFIED_KEY_TTL);
        }
        if verified.len() < VERIFIED_KEY_CAPACITY {
            verified.insert(token.to_owned(), (info.clone(), Instant::now()));
        }
    }

    fn take_token(&self, key_id: &str) -> Result<(), Duration> {
        let now = Instant::now();
        let mut buckets = locked(&self.buckets);
        let bucket = buckets.entry(key_id.to_owned()).or_insert(Bucket {
            tokens: self.burst,
            refilled: now,
        });
        let earned = now.duration_since(bucket.refilled).as_secs_f64() * self.rate_per_second;
        bucket.tokens = (bucket.tokens + earned).min(self.burst);
        bucket.refilled = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            return Ok(());
        }
        let wait = (1.0 - bucket.tokens) / self.rate_per_second;
        Err(Duration::from_secs_f64(wait.ceil().max(1.0)))
    }
}

pub async fn require_key(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let path = request.uri().path().to_owned();
    if PUBLIC_PATHS.contains(&path.as_str()) {
        return Ok(next.run(request).await);
    }
    let token = request
        .headers()
        .get(KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or(ApiError::Unauthorized)?
        .to_owned();
    let info = if let Some(info) = state.auth.verified(&token) {
        info
    } else {
        let info = state
            .store
            .verify_api_key(&token)
            .await?
            .ok_or(ApiError::Unauthorized)?;
        state.auth.remember(&token, &info);
        info
    };
    let route_scope = (path == BACKUP_PATH).then_some(BACKUP_SCOPE);
    let permitted = info
        .scopes
        .iter()
        .any(|scope| scope == ADMIN_SCOPE || Some(scope.as_str()) == route_scope);
    if !permitted {
        return Err(ApiError::Forbidden);
    }
    state
        .auth
        .take_token(&info.id)
        .map_err(ApiError::RateLimited)?;
    if state.store.is_sealed() && path != UNSEAL_PATH {
        return Err(ApiError::Sealed);
    }
    request.extensions_mut().insert(info);
    Ok(next.run(request).await)
}
