use std::collections::HashSet;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::Value;

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}, see docs/drills.md"))
}

pub fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

pub fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |value| {
        value
            .parse()
            .unwrap_or_else(|_| panic!("{name} must be a whole number"))
    })
}

pub fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

pub struct Api {
    agent: ureq::Agent,
    base: String,
    key: String,
}

type Answer = Option<(u16, Value)>;

fn read(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Answer {
    let mut response = response.ok()?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    Some((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

impl Api {
    pub fn from_env() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(10)))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            base: env("FASTWA_DRILL_BASE_URL")
                .trim_end_matches('/')
                .to_owned(),
            key: env("FASTWA_DRILL_API_KEY"),
        }
    }

    pub fn get(&self, path: &str) -> Answer {
        read(
            self.agent
                .get(format!("{}{path}", self.base))
                .header("X-Api-Key", &self.key)
                .call(),
        )
    }

    pub fn post(&self, path: &str) -> Answer {
        read(
            self.agent
                .post(format!("{}{path}", self.base))
                .header("X-Api-Key", &self.key)
                .send_empty(),
        )
    }

    pub fn session(&self, name: &str) -> Option<Value> {
        match self.get(&format!("/api/v1/sessions/{name}"))? {
            (200, body) => Some(body),
            _ => None,
        }
    }

    pub fn session_names(&self) -> Vec<String> {
        match self.get("/api/v1/sessions?all=true") {
            Some((200, Value::Array(sessions))) => sessions
                .iter()
                .filter_map(|session| session["name"].as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn is_working(&self, name: &str) -> bool {
        self.session(name)
            .is_some_and(|session| session["status"] == "WORKING")
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.get("/readyz"), Some((200, _)))
    }
}

pub fn docker(args: &[&str]) -> String {
    let output = Command::new("docker")
        .args(args)
        .output()
        .unwrap_or_else(|_| panic!("docker is not on the path"));
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn memory_mib(container: &str) -> Option<f64> {
    let output = Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.MemUsage}}",
            container,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_mib(String::from_utf8_lossy(&output.stdout).split('/').next()?)
}

fn parse_mib(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f64 = text[..split].parse().ok()?;
    match text[split..].to_ascii_lowercase().as_str() {
        "b" => Some(number / 1_048_576.0),
        "kib" | "kb" => Some(number / 1024.0),
        "mib" | "mb" => Some(number),
        "gib" | "gb" => Some(number * 1024.0),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct Delivery {
    pub event: String,
    pub event_id: String,
    pub message_id: String,
}

#[derive(Default)]
struct Shared {
    rejecting: AtomicBool,
    deliveries: Mutex<Vec<Delivery>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn record(State(shared): State<Arc<Shared>>, body: Bytes) -> StatusCode {
    if shared.rejecting.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if let Ok(envelope) = serde_json::from_slice::<Value>(&body) {
        let event = envelope["event"].as_str().unwrap_or_default();
        if event == "message" || event == "message.any" {
            locked(&shared.deliveries).push(Delivery {
                event: event.to_owned(),
                event_id: envelope["id"].as_str().unwrap_or_default().to_owned(),
                message_id: envelope["payload"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
    }
    StatusCode::NO_CONTENT
}

pub struct Receiver {
    shared: Arc<Shared>,
}

impl Receiver {
    pub fn start(port: u16) -> Self {
        let shared = Arc::new(Shared::default());
        let state = Arc::clone(&shared);
        let (ready, listening) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
                    .await
                    .unwrap_or_else(|_| {
                        panic!("port {port} is taken, set FASTWA_DRILL_RECEIVER_PORT")
                    });
                ready.send(()).unwrap();
                let app = Router::new().fallback(record).with_state(state);
                axum::serve(listener, app).await.unwrap();
            });
        });
        listening.recv().unwrap();
        Self { shared }
    }

    pub fn reject(&self, on: bool) {
        self.shared.rejecting.store(on, Ordering::SeqCst);
    }

    pub fn deliveries(&self) -> Vec<Delivery> {
        locked(&self.shared.deliveries).clone()
    }

    pub fn delivered_ids(&self) -> HashSet<String> {
        self.deliveries()
            .into_iter()
            .map(|delivery| delivery.message_id)
            .collect()
    }
}
