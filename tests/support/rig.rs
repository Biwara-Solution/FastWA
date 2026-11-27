#![allow(clippy::missing_panics_doc, clippy::must_use_candidate)]

use std::collections::HashMap;
use std::sync::Arc;

use crate::fakes::{FakeClock, FakeProtocol};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use fastwa_server::config::Config;
use fastwa_server::{AppState, router};
use fastwa_store::{MasterKey, Store};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

pub const MASTER_KEY_HEX: &str = "0101010101010101010101010101010101010101010101010101010101010101";
pub const ADMIN_KEY: &str = "5f1c0ab7d9e24c6e8b3a41f7c2d09e86a1b4c7d3e5f60812934a5b6c7d8e9f01";

pub fn config(overrides: &[(&str, &str)]) -> Config {
    let mut env: HashMap<String, String> = HashMap::new();
    env.insert("WAHA_API_KEY".to_owned(), ADMIN_KEY.to_owned());
    env.insert(
        "FASTWA_WEBHOOK_ALLOW".to_owned(),
        "channels:8080".to_owned(),
    );
    for (name, value) in overrides {
        env.insert((*name).to_owned(), (*value).to_owned());
    }
    Config::from_lookup(|name| env.get(name).cloned()).unwrap()
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
    pub bytes: Vec<u8>,
}

pub struct Rig {
    pub dir: TempDir,
    pub store: Arc<Store>,
    pub protocol: Arc<FakeProtocol>,
    pub clock: Arc<FakeClock>,
    pub state: AppState,
    pub router: Router,
}

pub async fn rig(sealed: bool) -> Rig {
    rig_with(sealed, &[]).await
}

pub async fn rig_with(sealed: bool, overrides: &[(&str, &str)]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    if !sealed {
        store.unseal(MasterKey::from_bytes([1; 32])).await.unwrap();
    }
    let protocol = Arc::new(FakeProtocol::new(Vec::new()));
    let clock = Arc::new(FakeClock::new(0));
    let state = AppState::new(
        config(overrides),
        store.clone(),
        protocol.clone(),
        clock.clone(),
    )
    .await
    .unwrap();
    Rig {
        dir,
        store,
        protocol,
        clock,
        router: router(state.clone()),
        state,
    }
}

impl Rig {
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        body: Vec<u8>,
    ) -> Reply {
        self.send_accepting(method, path, key, None, body).await
    }

    pub async fn send_accepting(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        accept: Option<&str>,
        body: Vec<u8>,
    ) -> Reply {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            builder = builder.header("X-Api-Key", key);
        }
        if let Some(accept) = accept {
            builder = builder.header("Accept", accept);
        }
        if !body.is_empty() {
            builder = builder.header("Content-Type", "application/json");
        }
        let request = builder.body(Body::from(body)).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            bytes: bytes.to_vec(),
        }
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let bytes = body.map(|body| serde_json::to_vec(body).unwrap());
        let reply = self
            .send(method, path, Some(ADMIN_KEY), bytes.unwrap_or_default())
            .await;
        (reply.status, reply.body)
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, Some(body)).await
    }
}
