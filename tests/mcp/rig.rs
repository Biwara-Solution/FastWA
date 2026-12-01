use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use fastwa_mcp::config::Config;
use fastwa_mcp::rpc::Server;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const API_KEY: &str = "fixture-key";
pub const BEARER: &str = "fixture-bearer";

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub raw: Vec<u8>,
    pub headers: HashMap<String, String>,
}

#[derive(Default)]
struct Shared {
    seen: Mutex<Vec<Seen>>,
    answers: Mutex<VecDeque<(u16, Value)>>,
    identity: Mutex<Value>,
    identity_reads: Mutex<usize>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn answer(
    State(shared): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if uri.path() == "/api/v1/keys/self" {
        *locked(&shared.identity_reads) += 1;
        return axum::Json(locked(&shared.identity).clone()).into_response();
    }
    locked(&shared.seen).push(Seen {
        method: method.to_string(),
        path: uri
            .path_and_query()
            .map(ToString::to_string)
            .unwrap_or_default(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        raw: body.to_vec(),
        headers: headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect(),
    });
    let (status, body) = locked(&shared.answers)
        .pop_front()
        .unwrap_or((200, json!({})));
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        axum::Json(body),
    )
        .into_response();
    if status == 429 {
        response
            .headers_mut()
            .insert("retry-after", HeaderValue::from_static("120"));
    }
    response
}

pub struct FakeFastWa {
    address: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl FakeFastWa {
    pub async fn start() -> Self {
        let shared = Arc::new(Shared::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&shared));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            address,
            shared,
            task,
        }
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn set_identity(&self, identity: Value) {
        *locked(&self.shared.identity) = identity;
    }

    #[must_use]
    pub fn identity_reads(&self) -> usize {
        *locked(&self.shared.identity_reads)
    }

    pub fn answer_next(&self, status: u16, body: Value) {
        locked(&self.shared.answers).push_back((status, body));
    }

    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        locked(&self.shared.seen).clone()
    }
}

impl Drop for FakeFastWa {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Rig {
    pub fake: FakeFastWa,
    pub server: Arc<Server>,
}

pub fn key_identity(scopes: &[&str], recipients: &[&str]) -> Value {
    if scopes == ["admin"] {
        return json!({"admin": true});
    }
    json!({
        "id": "0f3a9c51d27be648",
        "scopes": scopes,
        "sessions": ["alpha"],
        "recipients": recipients,
        "dailySendCap": null,
        "sentToday": 0
    })
}

pub fn config(base_url: &str) -> Config {
    Config {
        base_url: base_url.to_owned(),
        api_key: API_KEY.to_owned(),
        bearer: Some(BEARER.to_owned()),
        scopes: ["admin".to_owned()].into(),
        allowed_recipients: None,
        media_dir: None,
        max_media_bytes: 1024,
        bind: "127.0.0.1:0".to_owned(),
        allowed_origin_hosts: ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .map(|host| (*host).to_owned())
            .collect(),
    }
}

impl Rig {
    pub async fn new(scopes: &[&str], recipients: &[&str]) -> Self {
        Self::with(scopes, recipients, |_| {}).await
    }

    pub async fn with(
        scopes: &[&str],
        recipients: &[&str],
        adjust: impl FnOnce(&mut Config),
    ) -> Self {
        let fake = FakeFastWa::start().await;
        fake.set_identity(key_identity(scopes, recipients));
        let mut config = config(&fake.url());
        adjust(&mut config);
        let server = Arc::new(Server::new(config));
        Self { fake, server }
    }

    pub async fn rpc(&self, message: Value) -> Option<Value> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.handle(&message))
            .await
            .unwrap()
    }

    pub async fn tool_names(&self) -> Vec<String> {
        let reply = self
            .rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .await
            .unwrap();
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    pub async fn call(&self, name: &str, arguments: Value) -> Value {
        self.rpc(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
        .await
        .unwrap()
    }
}

pub fn multipart_parts(seen: &Seen) -> Vec<(String, String)> {
    let boundary = seen.headers["content-type"]
        .split("boundary=")
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    let text = String::from_utf8_lossy(&seen.raw).into_owned();
    let delimiter = format!("--{boundary}");
    let chunks: Vec<&str> = text.split(&delimiter).collect();
    chunks[1..chunks.len() - 1]
        .iter()
        .map(|chunk| {
            let (headers, body) = chunk
                .trim_start()
                .split_once("\r\n\r\n")
                .unwrap_or_default();
            let name = headers
                .split("name=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_default();
            let body = body.strip_suffix("\r\n").unwrap_or(body);
            (name.to_owned(), body.to_owned())
        })
        .collect()
}
