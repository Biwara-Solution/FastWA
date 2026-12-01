use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use fastwa_core::capacity::Capacity;
use fastwa_core::domain::{ChatId, MessageId, SessionName, SessionStatus};
use fastwa_core::port::{ProtocolEvent, Redacted};
use fastwa_core::sessions::SystemJitter;
use fastwa_server::clock::SystemClock;
use fastwa_server::config::WebhookAllow;
use fastwa_server::resources::refresh_or_keep;
use fastwa_server::webhooks::WebhookSender;
use fastwa_server::{AppState, files, maintenance, router};
use fastwa_store::{MasterKey, Store};
use fastwa_tests::fakes::{FakeProtocol, fixture_me};
use fastwa_tests::rig::{ADMIN_KEY, config};
use serde_json::{Value, json};
use tokio::task::JoinHandle as TaskHandle;
use tokio::time::MissedTickBehavior;
use tower::ServiceExt;

use crate::harness::{env_number, env_or};

const SESSIONS: usize = 300;
const CHAT: &str = "628000000002@c.us";
const DRAIN: Duration = Duration::from_secs(300);
const GROWTH_LIMIT_PER_MILLE: u64 = 100;

struct Settings {
    seconds: u64,
    sample_seconds: u64,
    warmup_seconds: u64,
    inbound_per_second: u64,
    sends_per_second: u64,
    out_dir: PathBuf,
}

fn settings() -> Settings {
    let seconds = env_number("FASTWA_SOAK_SECS", 21_600);
    Settings {
        seconds,
        sample_seconds: env_number("FASTWA_SOAK_SAMPLE_SECS", 30),
        warmup_seconds: env_number("FASTWA_SOAK_WARMUP_SECS", (seconds / 4).min(3600)),
        inbound_per_second: env_number("FASTWA_SOAK_INBOUND_PER_SEC", 20),
        sends_per_second: env_number("FASTWA_SOAK_SENDS_PER_SEC", 5),
        out_dir: PathBuf::from(env_or("FASTWA_SOAK_OUT", ".")),
    }
}

#[derive(Default)]
struct Counters {
    injected: AtomicU64,
    sent_ok: AtomicU64,
    send_failed: AtomicU64,
}

#[derive(Default)]
struct Progress {
    next: u64,
    ahead: BTreeSet<u64>,
}

#[derive(Default)]
struct Ledger {
    sessions: Mutex<HashMap<String, Progress>>,
    received: AtomicU64,
    duplicates: AtomicU64,
}

async fn receive(State(ledger): State<Arc<Ledger>>, body: Bytes) -> StatusCode {
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let session = event["session"].as_str().unwrap_or_default().to_owned();
    let sequence = event["payload"]["id"]
        .as_str()
        .and_then(|id| id.rsplit('_').next())
        .and_then(|tail| tail.strip_prefix('M'))
        .and_then(|digits| digits.parse::<u64>().ok());
    let Some(sequence) = sequence else {
        return StatusCode::BAD_REQUEST;
    };
    let mut sessions = ledger
        .sessions
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let progress = sessions.entry(session).or_default();
    if sequence < progress.next || !progress.ahead.insert(sequence) {
        ledger.duplicates.fetch_add(1, Ordering::SeqCst);
    } else {
        ledger.received.fetch_add(1, Ordering::SeqCst);
        while progress.ahead.remove(&progress.next) {
            progress.next += 1;
        }
    }
    StatusCode::NO_CONTENT
}

fn status_kb(field: &str) -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
                .and_then(|value| value.split_whitespace().next()?.parse().ok())
        })
        .unwrap_or(0)
}

fn rss_kb() -> u64 {
    status_kb("VmRSS")
}

fn megabytes(kb: u64) -> String {
    format!("{}.{}", kb / 1024, kb % 1024 * 10 / 1024)
}

fn sampler(
    path: PathBuf,
    data_dir: PathBuf,
    interval: u64,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    ledger: Arc<Ledger>,
) -> JoinHandle<Vec<(u64, u64)>> {
    thread::spawn(move || {
        let start = Instant::now();
        let mut samples = Vec::new();
        let mut file = File::create(path).unwrap();
        writeln!(
            file,
            "elapsed_secs,rss_kb,rss_anon_kb,rss_file_kb,wal_kb,threads,injected,received,sent"
        )
        .unwrap();
        loop {
            let elapsed = start.elapsed().as_secs();
            let rss = rss_kb();
            samples.push((elapsed, rss));
            writeln!(
                file,
                "{elapsed},{rss},{},{},{},{},{},{},{}",
                status_kb("RssAnon"),
                status_kb("RssFile"),
                fs::metadata(data_dir.join("fastwa.db-wal")).map_or(0, |meta| meta.len() / 1024),
                status_kb("Threads"),
                counters.injected.load(Ordering::SeqCst),
                ledger.received.load(Ordering::SeqCst),
                counters.sent_ok.load(Ordering::SeqCst),
            )
            .unwrap();
            file.flush().unwrap();
            if stop.load(Ordering::SeqCst) {
                return samples;
            }
            for _ in 0..interval {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    })
}

fn growth_per_mille(samples: &[(u64, u64)], warmup: u64) -> Option<u64> {
    let after: Vec<u64> = samples
        .iter()
        .filter(|(elapsed, _)| *elapsed >= warmup)
        .map(|(_, rss)| *rss)
        .collect();
    if after.len() < 2 {
        return None;
    }
    let window = (after.len() / 4).clamp(1, 10);
    let mean = |part: &[u64]| part.iter().sum::<u64>() / u64::try_from(part.len()).unwrap();
    let base = mean(&after[..window]).max(1);
    let end = mean(&after[after.len() - window..]);
    Some((end * 1000 / base).saturating_sub(1000))
}

async fn request(
    router: &Router,
    body: &Value,
    headers: &[(&str, String)],
    path: &str,
) -> StatusCode {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("X-Api-Key", ADMIN_KEY)
        .header("Content-Type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    let request = builder
        .body(Body::from(serde_json::to_vec(body).unwrap()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    status
}

fn ticker(per_second: u64) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(Duration::from_micros(1_000_000 / per_second.max(1)));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

async fn inject(
    protocol: Arc<FakeProtocol>,
    names: Arc<Vec<SessionName>>,
    per_second: u64,
    deadline: Instant,
    counters: Arc<Counters>,
) {
    let mut ticker = ticker(per_second);
    let chat = ChatId::try_from(CHAT).unwrap();
    let mut sequences = vec![0u64; names.len()];
    let mut turn = 0;
    while Instant::now() < deadline {
        ticker.tick().await;
        let slot = turn % names.len();
        turn += 1;
        let id = MessageId::try_from(format!("M{}", sequences[slot])).unwrap();
        sequences[slot] += 1;
        let timestamp_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        protocol
            .emit(
                &names[slot],
                ProtocolEvent::Message {
                    id,
                    chat: chat.clone(),
                    from_me: false,
                    timestamp_secs,
                    text: Some(Redacted::new("Pesanan siap diambil".to_owned())),
                    media: None,
                },
            )
            .await;
        counters.injected.fetch_add(1, Ordering::SeqCst);
    }
}

async fn send(
    router: Router,
    names: Arc<Vec<SessionName>>,
    per_second: u64,
    deadline: Instant,
    counters: Arc<Counters>,
) {
    let mut ticker = ticker(per_second);
    let mut turn = 0usize;
    while Instant::now() < deadline {
        ticker.tick().await;
        let name = &names[turn % names.len()];
        let body = json!({"session": name.as_str(), "chatId": CHAT, "text": "Terima kasih"});
        let key = format!("soak-{turn}");
        turn += 1;
        let status = request(
            &router,
            &body,
            &[("Idempotency-Key", key)],
            "/api/v1/sendText",
        )
        .await;
        let tally = if status == StatusCode::CREATED {
            &counters.sent_ok
        } else {
            &counters.send_failed
        };
        tally.fetch_add(1, Ordering::SeqCst);
    }
}

async fn connect_all(state: &AppState, protocol: &FakeProtocol, names: &[SessionName]) {
    for _ in 0..1200 {
        let mut waiting = 0;
        for name in names {
            if state.sessions.state(name).status != SessionStatus::Working {
                waiting += 1;
                protocol
                    .emit(name, ProtocolEvent::Connected(Some(fixture_me())))
                    .await;
            }
        }
        if waiting == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the sessions never all reached WORKING");
}

struct Live {
    state: AppState,
    dir: tempfile::TempDir,
    tasks: Vec<TaskHandle<()>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Outcome {
    samples: Vec<(u64, u64)>,
    rss_before_sessions: u64,
    rss_sessions_up: u64,
    database_bytes: u64,
}

async fn boot(ledger: &Arc<Ledger>) -> (Live, Arc<FakeProtocol>, String) {
    let mut tasks = Vec::new();
    let receiver = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = format!("http://{}/hook", receiver.local_addr().unwrap());
    let app = Router::new()
        .fallback(receive)
        .with_state(Arc::clone(ledger));
    tasks.push(tokio::spawn(async move {
        let _ = axum::serve(receiver, app).await;
    }));
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().to_string_lossy().into_owned();
    let store = Arc::new(Store::open(&dir.path().join("fastwa.db")).unwrap());
    store.unseal(MasterKey::from_bytes([1; 32])).await.unwrap();
    let protocol = Arc::new(FakeProtocol::new(Vec::new()));
    protocol.keep_events_open();
    protocol.discard_calls();
    let clock = Arc::new(SystemClock);
    let state = AppState::new(
        config(&[
            ("FASTWA_DATA_DIR", data_dir.as_str()),
            ("FASTWA_WEBHOOK_ALLOW", "127.0.0.1"),
            ("FASTWA_RATE_LIMIT_PER_SECOND", "1000000"),
            ("FASTWA_RATE_LIMIT_BURST", "1000000"),
        ]),
        store.clone(),
        protocol.clone(),
        clock.clone(),
    )
    .await
    .unwrap();
    let sender = Arc::new(WebhookSender::new(
        store.clone(),
        clock,
        Arc::new(SystemJitter),
        WebhookAllow::parse("127.0.0.1").unwrap(),
    ));
    tasks.push(tokio::spawn(sender.run()));
    tasks.push(tokio::spawn(maintenance::sends(
        state.messages.clone(),
        state.store.clone(),
    )));
    tasks.push(tokio::spawn(files::maintain(state.files.clone())));
    tasks.push(tokio::spawn({
        let capacity: Arc<Capacity> = state.capacity.clone();
        async move {
            loop {
                refresh_or_keep(&capacity);
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }));
    (Live { state, dir, tasks }, protocol, hook)
}

async fn open_sessions(
    app: &Router,
    state: &AppState,
    protocol: &FakeProtocol,
    hook: &str,
) -> Vec<SessionName> {
    let mut names = Vec::new();
    for index in 0..SESSIONS {
        let name = format!("soak_{index:03}");
        let body = json!({
            "name": name,
            "start": true,
            "config": {"webhooks": [{"url": hook, "events": ["message"]}]},
        });
        assert_eq!(
            request(app, &body, &[], "/api/v1/sessions").await,
            StatusCode::CREATED
        );
        names.push(SessionName::try_from(name).unwrap());
    }
    connect_all(state, protocol, &names).await;
    names
}

async fn run(
    settings: &Settings,
    counters: &Arc<Counters>,
    ledger: &Arc<Ledger>,
) -> (Live, Outcome) {
    let rss_before_sessions = rss_kb();
    let (live, protocol, hook) = boot(ledger).await;
    let app = router(live.state.clone());
    let names = open_sessions(&app, &live.state, &protocol, &hook).await;
    let rss_sessions_up = rss_kb();
    let names = Arc::new(names);
    let stop = Arc::new(AtomicBool::new(false));
    let samples = sampler(
        settings.out_dir.join("soak-rss.csv"),
        live.dir.path().to_path_buf(),
        settings.sample_seconds,
        stop.clone(),
        counters.clone(),
        ledger.clone(),
    );
    let deadline = Instant::now() + Duration::from_secs(settings.seconds);
    let traffic = [
        tokio::spawn(inject(
            protocol.clone(),
            names.clone(),
            settings.inbound_per_second,
            deadline,
            counters.clone(),
        )),
        tokio::spawn(send(
            app,
            names,
            settings.sends_per_second,
            deadline,
            counters.clone(),
        )),
    ];
    for task in traffic {
        task.await.unwrap();
    }
    let drain_until = Instant::now() + DRAIN;
    while ledger.received.load(Ordering::SeqCst) < counters.injected.load(Ordering::SeqCst)
        && Instant::now() < drain_until
    {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    stop.store(true, Ordering::SeqCst);
    let samples = samples.join().unwrap();
    let database_bytes =
        fs::metadata(live.dir.path().join("fastwa.db")).map_or(0, |meta| meta.len());
    assert_eq!(
        protocol.text_sends(),
        counters.sent_ok.load(Ordering::SeqCst),
        "a send reached the protocol a different number of times than the API answered 201"
    );
    (
        live,
        Outcome {
            samples,
            rss_before_sessions,
            rss_sessions_up,
            database_bytes,
        },
    )
}

#[cfg(feature = "dhat-heap")]
fn owner(frames: &[String]) -> String {
    let paths: Vec<&str> = frames
        .iter()
        .filter_map(|frame| frame.rsplit_once(" (").map(|(_, path)| path))
        .collect();
    let file = |path: &str| path.split(':').next().unwrap_or(path).to_owned();
    if let Some(path) = paths.iter().find(|path| {
        (path.starts_with("fastwa-") || path.starts_with("tests/"))
            && !path.starts_with("tests/drills/main.rs")
    }) {
        return file(path);
    }
    paths
        .iter()
        .filter_map(|path| path.split('/').next())
        .find(|part| part.contains('.') && part.contains('-') && !part.starts_with("dhat-"))
        .map_or_else(
            || "std or unknown".to_owned(),
            |part| format!("dependency {part}"),
        )
}

#[cfg(feature = "dhat-heap")]
fn heap_owners(profile: &std::path::Path, out_dir: &std::path::Path) {
    let parsed: Value = serde_json::from_slice(&fs::read(profile).unwrap()).unwrap();
    let table: Vec<String> = parsed["ftbl"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame.as_str().unwrap_or_default().to_owned())
        .collect();
    let mut owners: HashMap<String, (u64, u64)> = HashMap::new();
    for point in parsed["pps"].as_array().unwrap() {
        let frames: Vec<String> = point["fs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|index| table.get(usize::try_from(index).ok()?).cloned())
            .collect();
        let entry = owners.entry(owner(&frames)).or_default();
        entry.0 += point["eb"].as_u64().unwrap_or(0);
        entry.1 += point["gb"].as_u64().unwrap_or(0);
    }
    let mut ranked: Vec<(String, (u64, u64))> = owners.into_iter().collect();
    ranked.sort_by_key(|(_, (live, peak))| std::cmp::Reverse((*live).max(*peak)));
    let mut csv = File::create(out_dir.join("soak-heap-owners.csv")).unwrap();
    writeln!(csv, "owner,live_bytes_at_end,live_bytes_at_peak").unwrap();
    for (name, (live, peak)) in &ranked {
        writeln!(csv, "{name},{live},{peak}").unwrap();
    }
    let sessions = u64::try_from(SESSIONS).unwrap();
    let live_total: u64 = ranked.iter().map(|(_, (live, _))| live).sum();
    println!(
        "SOAK heap live at end: {live_total} bytes, {} per session",
        live_total / sessions
    );
    for (name, (live, peak)) in ranked.iter().take(15) {
        println!("SOAK heap owner {name}: end {live} bytes, peak {peak} bytes");
    }
}

#[test]
#[ignore = "runs for FASTWA_SOAK_SECS, see docs/drills.md"]
fn three_hundred_sessions_hold_flat_memory_and_lose_no_event() {
    let settings = settings();
    fs::create_dir_all(&settings.out_dir).unwrap();
    #[cfg(feature = "dhat-heap")]
    let profile_path = settings.out_dir.join("dhat-heap.json");
    #[cfg(feature = "dhat-heap")]
    let profiler = dhat::Profiler::builder().file_name(&profile_path).build();
    let counters = Arc::new(Counters::default());
    let ledger = Arc::new(Ledger::default());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (live, outcome) = runtime.block_on(run(&settings, &counters, &ledger));
    #[cfg(feature = "dhat-heap")]
    {
        drop(profiler);
        heap_owners(&profile_path, &settings.out_dir);
    }
    drop(live);

    let first = outcome.samples.first().map_or(0, |sample| sample.1);
    let last = outcome.samples.last().map_or(0, |sample| sample.1);
    let at_warmup = outcome
        .samples
        .iter()
        .find(|(elapsed, _)| *elapsed >= settings.warmup_seconds)
        .map_or(0, |sample| sample.1);
    let sessions = u64::try_from(SESSIONS).unwrap();
    let per_session_kb = outcome
        .rss_sessions_up
        .saturating_sub(outcome.rss_before_sessions)
        / sessions;
    println!(
        "SOAK rss_mb before_sessions={} sessions_up={} first_sample={} at_warmup={} end={}",
        megabytes(outcome.rss_before_sessions),
        megabytes(outcome.rss_sessions_up),
        megabytes(first),
        megabytes(at_warmup),
        megabytes(last),
    );
    println!(
        "SOAK kb_per_session={per_session_kb} database_mb={}",
        megabytes(outcome.database_bytes / 1024),
    );
    let injected = counters.injected.load(Ordering::SeqCst);
    let received = ledger.received.load(Ordering::SeqCst);
    let duplicates = ledger.duplicates.load(Ordering::SeqCst);
    let sent = counters.sent_ok.load(Ordering::SeqCst);
    let send_failed = counters.send_failed.load(Ordering::SeqCst);
    println!(
        "SOAK events injected={injected} received={received} duplicates={duplicates} sent={sent} send_failed={send_failed}"
    );

    let mut failures = Vec::new();
    match growth_per_mille(&outcome.samples, settings.warmup_seconds) {
        Some(growth) => {
            println!("SOAK rss_growth_per_mille_after_warmup={growth}");
            if growth > GROWTH_LIMIT_PER_MILLE {
                failures.push(format!("RSS grew {growth} per mille after warmup"));
            }
        }
        None => failures.push("fewer than two samples after warmup".to_owned()),
    }
    if received < injected {
        failures.push(format!("{} events lost", injected - received));
    }
    if duplicates > 0 {
        failures.push(format!("{duplicates} events duplicated"));
    }
    if send_failed > 0 {
        failures.push(format!("{send_failed} sends failed"));
    }
    assert!(failures.is_empty(), "{failures:?}");
}
