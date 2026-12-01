#![allow(clippy::missing_panics_doc, clippy::must_use_candidate)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::fakes::{FakeClock, FakeProtocol, FakeStats, fixture_me};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::SessionName;
use fastwa_core::port::ProtocolEvent;
use fastwa_server::config::Config;
use fastwa_server::{AppState, router};
use fastwa_store::{MasterKey, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

pub const MASTER_KEY_HEX: &str = "0101010101010101010101010101010101010101010101010101010101010101";
pub const ADMIN_KEY: &str = "5f1c0ab7d9e24c6e8b3a41f7c2d09e86a1b4c7d3e5f60812934a5b6c7d8e9f01";

pub fn config(overrides: &[(&str, &str)]) -> Config {
    let mut env: HashMap<String, String> = HashMap::new();
    env.insert("FASTWA_API_KEY".to_owned(), ADMIN_KEY.to_owned());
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
    pub stats: Arc<FakeStats>,
    pub state: AppState,
    pub router: Router,
}

pub async fn rig(sealed: bool) -> Rig {
    rig_with(sealed, &[]).await
}

pub async fn rig_with(sealed: bool, overrides: &[(&str, &str)]) -> Rig {
    rig_scripted(sealed, overrides, Vec::new()).await
}

pub async fn rig_scripted(
    sealed: bool,
    overrides: &[(&str, &str)],
    script: Vec<ProtocolEvent>,
) -> Rig {
    rig_on(tempfile::tempdir().unwrap(), sealed, overrides, script).await
}

pub async fn rig_on(
    dir: TempDir,
    sealed: bool,
    overrides: &[(&str, &str)],
    script: Vec<ProtocolEvent>,
) -> Rig {
    let data_dir = dir.path().to_string_lossy().into_owned();
    let mut settings = vec![("FASTWA_DATA_DIR", data_dir.as_str())];
    settings.extend_from_slice(overrides);
    let clock = Arc::new(FakeClock::new(0));
    let store = Arc::new(
        Store::open(&dir.path().join("fastwa.db"))
            .unwrap()
            .with_clock(clock.clone()),
    );
    if !sealed {
        store.unseal(MasterKey::from_bytes([1; 32])).await.unwrap();
    }
    let protocol = Arc::new(FakeProtocol::new(script));
    let fake_usage = Arc::new(FakeStats::default());
    let config = config(&settings);
    let shared_clock: Arc<dyn fastwa_core::port::Clock> = clock.clone();
    let wiring = fastwa_server::state::Wiring {
        capacity: Arc::new(Capacity::new(fake_usage.clone())),
        ..fastwa_server::state::Wiring::standard(&config, &store, &shared_clock)
    };
    let state = AppState::assemble(
        config,
        store.clone(),
        protocol.clone(),
        shared_clock,
        wiring,
    )
    .await
    .unwrap();
    Rig {
        dir,
        store,
        protocol,
        clock,
        stats: fake_usage,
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
        self.send_with(method, path, key, &[], body).await
    }

    pub async fn send_accepting(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        accept: Option<&str>,
        body: Vec<u8>,
    ) -> Reply {
        let headers: Vec<(&str, &str)> = accept
            .map(|accept| ("Accept", accept))
            .into_iter()
            .collect();
        self.send_with(method, path, key, &headers, body).await
    }

    pub async fn send_with(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Reply {
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        if let Some(key) = key {
            builder = builder.header("X-Api-Key", key);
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

    pub async fn working_session(&self, name: &str) {
        self.protocol.keep_events_open();
        let (status, body) = self
            .post("/api/v1/sessions", &json!({"name": name, "start": true}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.wait_working(name).await;
    }

    pub async fn wait_working(&self, name: &str) {
        let session = SessionName::try_from(name).unwrap();
        for _ in 0..200 {
            self.protocol
                .emit(&session, ProtocolEvent::Connected(Some(fixture_me())))
                .await;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let (_, shown) = self.get(&format!("/api/v1/sessions/{name}")).await;
            if shown["status"] == "WORKING" {
                return;
            }
        }
        panic!("session never reached WORKING");
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, Some(body)).await
    }
}

impl Rig {
    pub async fn post_with_header(
        &self,
        path: &str,
        header: (&str, &str),
        body: &Value,
    ) -> (StatusCode, Value) {
        let reply = self
            .send_with(
                Method::POST,
                path,
                Some(ADMIN_KEY),
                &[header],
                serde_json::to_vec(body).unwrap(),
            )
            .await;
        (reply.status, reply.body)
    }
}

pub fn route_pairs(router: &Router) -> std::collections::BTreeSet<(String, String)> {
    const FIELDS: [(&str, &str); 5] = [
        ("get", "GET"),
        ("post", "POST"),
        ("put", "PUT"),
        ("delete", "DELETE"),
        ("patch", "PATCH"),
    ];
    let shown = format!("{router:?}");
    let (method_table, path_table) = shown.split_once("node: Node").unwrap();
    let mut paths: HashMap<&str, &str> = HashMap::new();
    for chunk in path_table.split("RouteId(").skip(1) {
        if let Some((id, rest)) = chunk.split_once("): \"") {
            paths
                .entry(id)
                .or_insert_with(|| rest.split('"').next().unwrap());
        }
    }
    let mut found = std::collections::BTreeSet::new();
    for chunk in method_table.split("RouteId(").skip(1) {
        let id = chunk.split(')').next().unwrap();
        let path = paths[id];
        for (field, method) in FIELDS {
            if chunk.contains(&format!(" {field}: Route")) {
                found.insert((method.to_owned(), path.to_owned()));
            }
        }
    }
    found
}

pub fn route_paths(router: &Router) -> Vec<String> {
    let shown = format!("{router:?}");
    let mut paths: Vec<String> = shown
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|text| text.starts_with('/') && !text.contains("__private__"))
        .map(str::to_owned)
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

pub async fn working_rig() -> Rig {
    let rig = rig_scripted(
        false,
        &[],
        vec![ProtocolEvent::Connected(Some(fixture_me()))],
    )
    .await;
    rig.protocol.keep_events_open();
    let (status, _) = rig
        .post("/api/v1/sessions", &json!({"name": "alpha", "start": true}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    for _ in 0..200 {
        let (_, session) = rig.get("/api/v1/sessions/alpha").await;
        if session["status"] == "WORKING" {
            return rig;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the session never reached WORKING");
}
