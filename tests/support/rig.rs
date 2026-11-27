#![allow(clippy::missing_panics_doc, clippy::must_use_candidate)]

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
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

pub struct Rig {
    pub dir: TempDir,
    pub store: Arc<Store>,
    pub router: Router,
}

pub async fn rig(sealed: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    if !sealed {
        store.unseal(MasterKey::from_bytes([1; 32])).await.unwrap();
    }
    let state = AppState::new(config(&[]), store.clone());
    Rig {
        dir,
        store,
        router: router(state),
    }
}

impl Rig {
    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}
