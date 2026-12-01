use std::sync::Arc;
use std::time::Duration;

use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{FailureReason, ProtocolEvent, Redacted, SessionRecord, SessionStore};
use fastwa_core::sessions::{
    BACKOFF_CAP, BACKOFF_FLOOR, DEFAULT_CONCURRENT_STARTS, DEFAULT_START_DEADLINE, Input, Jitter,
    SessionState, Sessions, backoff, backoff_ceiling,
};
use fastwa_tests::fakes::{Call, FakeClock, FakeProtocol, FakeSessionStore, fixture_me};

struct FixedJitter(f64);

impl Jitter for FixedJitter {
    fn fraction(&self) -> f64 {
        self.0
    }
}

struct Rig {
    protocol: Arc<FakeProtocol>,
    store: Arc<FakeSessionStore>,
    clock: Arc<FakeClock>,
    sessions: Arc<Sessions>,
}

fn rig(script: Vec<ProtocolEvent>, jitter: f64, limit: usize) -> Rig {
    rig_with_deadline(script, jitter, limit, None)
}

fn rig_with_deadline(
    script: Vec<ProtocolEvent>,
    jitter: f64,
    limit: usize,
    deadline: Option<Duration>,
) -> Rig {
    let protocol = Arc::new(FakeProtocol::new(script));
    let store = Arc::new(FakeSessionStore::default());
    let clock = Arc::new(FakeClock::new(0));
    let mut sessions = Sessions::new(
        protocol.clone(),
        store.clone(),
        clock.clone(),
        Arc::new(FixedJitter(jitter)),
        limit,
    );
    if let Some(deadline) = deadline {
        sessions = sessions.with_start_deadline(deadline);
    }
    let sessions = Arc::new(sessions);
    Rig {
        protocol,
        store,
        clock,
        sessions,
    }
}

fn name(value: &str) -> SessionName {
    SessionName::try_from(value).unwrap()
}

async fn register(store: &FakeSessionStore, name: &SessionName) {
    store
        .put(&SessionRecord {
            name: name.clone(),
            status: SessionStatus::Stopped,
            config: String::new(),
        })
        .await
        .unwrap();
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

fn starts(protocol: &FakeProtocol) -> usize {
    protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::Start(_)))
        .count()
}

fn state(status: SessionStatus, reason: Option<FailureReason>) -> SessionState {
    SessionState {
        status,
        reason,
        me: None,
    }
}

#[test]
fn every_transition_of_the_machine() {
    use SessionStatus::{Failed, ScanQrCode, Starting, Stopped, Working};
    let dropped = || Input::Dropped(FailureReason::ConnectionLost);
    let logged_out = || Input::LoggedOut(FailureReason::LoggedOut);
    let table = [
        (Stopped, Input::Start, Some(Starting)),
        (Failed, Input::Start, Some(Starting)),
        (Starting, Input::QrIssued, Some(ScanQrCode)),
        (ScanQrCode, Input::QrIssued, Some(ScanQrCode)),
        (Starting, Input::Connected(None), Some(Working)),
        (ScanQrCode, Input::Connected(None), Some(Working)),
        (Starting, dropped(), Some(Failed)),
        (ScanQrCode, dropped(), Some(Failed)),
        (Working, dropped(), Some(Failed)),
        (Starting, logged_out(), Some(Failed)),
        (ScanQrCode, logged_out(), Some(Failed)),
        (Working, logged_out(), Some(Failed)),
        (Starting, Input::Stop, Some(Stopped)),
        (ScanQrCode, Input::Stop, Some(Stopped)),
        (Working, Input::Stop, Some(Stopped)),
        (Failed, Input::Stop, Some(Stopped)),
        (Stopped, Input::Stop, None),
        (Stopped, Input::QrIssued, None),
        (Stopped, Input::Connected(None), None),
        (Stopped, dropped(), None),
        (Stopped, logged_out(), None),
        (Starting, Input::Start, None),
        (ScanQrCode, Input::Start, None),
        (Working, Input::Start, None),
        (Working, Input::QrIssued, None),
        (Working, Input::Connected(None), None),
        (Failed, Input::QrIssued, None),
        (Failed, Input::Connected(None), None),
        (Failed, dropped(), None),
        (Failed, logged_out(), None),
    ];
    for (from, input, expected) in table {
        let next = state(from, None).apply(&input).map(|next| next.status);
        assert_eq!(next, expected, "{from:?} on {input:?}");
    }
}

#[test]
fn failed_keeps_its_reason_and_other_states_carry_none() {
    let failed = state(SessionStatus::Working, None)
        .apply(&Input::Dropped(FailureReason::ConnectionLost))
        .unwrap();
    assert_eq!(
        failed,
        state(SessionStatus::Failed, Some(FailureReason::ConnectionLost))
    );
    let restarted = failed.apply(&Input::Start).unwrap();
    assert_eq!(restarted, state(SessionStatus::Starting, None));
}

#[test]
fn the_identity_lives_only_while_the_session_works() {
    let working = state(SessionStatus::Starting, None)
        .apply(&Input::Connected(Some(fixture_me())))
        .unwrap();
    assert_eq!(working.status, SessionStatus::Working);
    assert_eq!(working.me, Some(fixture_me()));
    let failed = working
        .apply(&Input::Dropped(FailureReason::ConnectionLost))
        .unwrap();
    assert_eq!(failed.me, None);
    let stopped = working.apply(&Input::Stop).unwrap();
    assert_eq!(stopped.me, None);
}

#[tokio::test]
async fn walks_starting_qr_working_failed_in_order() {
    let rig = rig(
        vec![
            ProtocolEvent::Qr(Redacted::new("qr".into())),
            ProtocolEvent::Connected(None),
            ProtocolEvent::Disconnected {
                reason: FailureReason::ConnectionLost,
            },
        ],
        0.5,
        DEFAULT_CONCURRENT_STARTS,
    );
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(
        rig.store.status_history(),
        [
            SessionStatus::Starting,
            SessionStatus::ScanQrCode,
            SessionStatus::Working,
            SessionStatus::Failed
        ]
    );
    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Failed, Some(FailureReason::ConnectionLost))
    );
    runner.abort();
}

#[tokio::test]
async fn stop_ends_in_stopped_and_tells_the_protocol() {
    let rig = rig(vec![ProtocolEvent::Connected(None)], 0.5, 8);
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    runner.abort();
    rig.sessions.stop(&session).await.unwrap();
    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Stopped, None)
    );
    assert!(rig.protocol.calls().contains(&Call::Stop(session)));
}

#[tokio::test]
async fn fifty_starts_never_run_more_than_the_limit() {
    for limit in [DEFAULT_CONCURRENT_STARTS, 2] {
        let rig = rig(vec![ProtocolEvent::Connected(None)], 0.5, limit);
        rig.protocol.hold_starts();
        let mut runners = Vec::new();
        for index in 0..50 {
            let session = name(&format!("s{index}"));
            register(&rig.store, &session).await;
            let sessions = rig.sessions.clone();
            runners.push(tokio::spawn(async move { sessions.run(&session).await }));
        }
        settle().await;
        assert_eq!(rig.protocol.starts_in_flight(), limit);
        assert_eq!(starts(&rig.protocol), limit);
        rig.protocol.release_starts();
        settle().await;
        assert_eq!(starts(&rig.protocol), 50);
        assert_eq!(rig.protocol.peak_starts_in_flight(), limit);
        runners.iter().for_each(tokio::task::JoinHandle::abort);
    }
}

#[test]
fn backoff_stays_inside_its_bounds() {
    assert_eq!(BACKOFF_FLOOR, Duration::from_secs(2));
    assert_eq!(BACKOFF_CAP, Duration::from_secs(300));
    assert_eq!(backoff_ceiling(0), Duration::from_secs(2));
    assert_eq!(backoff_ceiling(1), Duration::from_secs(4));
    assert_eq!(backoff_ceiling(7), Duration::from_secs(256));
    assert_eq!(backoff_ceiling(8), BACKOFF_CAP);
    assert_eq!(backoff_ceiling(u32::MAX), BACKOFF_CAP);
    let mut previous = Duration::ZERO;
    for attempt in (0..70).chain([u32::MAX]) {
        let ceiling = backoff_ceiling(attempt);
        assert!(ceiling >= previous && ceiling >= BACKOFF_FLOOR && ceiling <= BACKOFF_CAP);
        previous = ceiling;
        for fraction in [0.0, 0.25, 0.5, 0.999_999, 1.0, 7.0, -3.0, f64::NAN] {
            assert!(
                backoff(attempt, fraction) <= ceiling,
                "attempt {attempt} fraction {fraction}"
            );
        }
        assert_eq!(backoff(attempt, 0.0), Duration::ZERO);
    }
    assert_eq!(backoff(1, 0.5), Duration::from_secs(2));
}

#[tokio::test]
async fn failed_starts_retry_with_growing_jittered_delay() {
    let rig = rig(Vec::new(), 0.5, 8);
    rig.protocol.refuse_every_call_with(500);
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(starts(&rig.protocol), 1);
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Failed);
    for (wait_ms, expected_starts) in [(999, 1), (1, 2), (1_999, 2), (1, 3), (3_999, 3), (1, 4)] {
        rig.clock.advance(Duration::from_millis(wait_ms));
        settle().await;
        assert_eq!(starts(&rig.protocol), expected_starts, "after {wait_ms} ms");
    }
    runner.abort();
}

#[tokio::test]
async fn a_dropped_connection_reconnects_after_the_jittered_delay() {
    let rig = rig(vec![ProtocolEvent::Connected(None)], 0.5, 8);
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(starts(&rig.protocol), 1);
    rig.clock.advance(Duration::from_millis(999));
    settle().await;
    assert_eq!(starts(&rig.protocol), 1);
    rig.clock.advance(Duration::from_millis(1));
    settle().await;
    assert_eq!(starts(&rig.protocol), 2);
    runner.abort();
}

#[tokio::test]
async fn a_logout_or_ban_ends_in_failed_with_its_reason_and_stops_reconnecting() {
    for reason in [
        FailureReason::LoggedOut,
        FailureReason::Banned,
        FailureReason::AccountLocked,
    ] {
        let rig = rig(
            vec![
                ProtocolEvent::Connected(None),
                ProtocolEvent::LoggedOut { reason },
            ],
            0.5,
            8,
        );
        let session = name("alpha");
        register(&rig.store, &session).await;
        let sessions = rig.sessions.clone();
        let runner = {
            let session = session.clone();
            tokio::spawn(async move { sessions.run(&session).await })
        };
        runner.await.unwrap().unwrap();
        assert_eq!(
            rig.sessions.state(&session),
            state(SessionStatus::Failed, Some(reason))
        );
        rig.clock.advance(BACKOFF_CAP * 3);
        settle().await;
        assert_eq!(starts(&rig.protocol), 1);
        assert_eq!(
            rig.store.get(&session).await.unwrap().unwrap().status,
            SessionStatus::Failed
        );
    }
}

fn run_in_background(rig: &Rig, session: &SessionName) -> tokio::task::JoinHandle<()> {
    let sessions = rig.sessions.clone();
    let session = session.clone();
    tokio::spawn(async move {
        let _ = sessions.run(&session).await;
    })
}

#[tokio::test]
async fn a_start_with_no_event_fails_at_the_default_deadline_and_retries_with_backoff() {
    assert_eq!(DEFAULT_START_DEADLINE, Duration::from_secs(60));
    let rig = rig(Vec::new(), 0.5, 8);
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;
    rig.clock.advance(Duration::from_millis(59_999));
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Starting);
    rig.clock.advance(Duration::from_millis(1));
    settle().await;
    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Failed, Some(FailureReason::StartFailed))
    );
    assert_eq!(starts(&rig.protocol), 1);
    rig.clock.advance(Duration::from_millis(1_000));
    settle().await;
    assert_eq!(starts(&rig.protocol), 2);
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Starting);
    runner.abort();
}

#[tokio::test]
async fn the_start_deadline_is_configurable() {
    let rig = rig_with_deadline(Vec::new(), 0.5, 8, Some(Duration::from_secs(5)));
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;
    rig.clock.advance(Duration::from_secs(5));
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Failed);
    runner.abort();
}

#[tokio::test]
async fn a_qr_code_or_a_connection_ends_the_deadline() {
    for event in [
        ProtocolEvent::Qr(Redacted::new("qr".into())),
        ProtocolEvent::Connected(None),
    ] {
        let rig = rig_with_deadline(vec![event], 0.5, 8, Some(Duration::from_secs(5)));
        rig.protocol.keep_events_open();
        let session = name("alpha");
        register(&rig.store, &session).await;
        let runner = run_in_background(&rig, &session);
        settle().await;
        let reached = rig.sessions.state(&session).status;
        rig.clock.advance(Duration::from_secs(3_600));
        settle().await;
        assert_eq!(rig.sessions.state(&session).status, reached);
        assert_eq!(starts(&rig.protocol), 1);
        runner.abort();
    }
}

#[tokio::test]
async fn me_and_reason_follow_the_state_into_the_store() {
    let rig = rig(vec![ProtocolEvent::Connected(Some(fixture_me()))], 0.5, 8);
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;
    assert_eq!(
        rig.store.identity(&session).await.unwrap(),
        (Some(fixture_me()), None)
    );
    rig.protocol
        .emit(
            &session,
            ProtocolEvent::Disconnected {
                reason: FailureReason::ConnectionLost,
            },
        )
        .await;
    settle().await;
    assert_eq!(
        rig.store.identity(&session).await.unwrap(),
        (None, Some(FailureReason::ConnectionLost))
    );
    runner.abort();
    rig.sessions.stop(&session).await.unwrap();
    assert_eq!(rig.store.identity(&session).await.unwrap(), (None, None));
}

#[tokio::test]
async fn forget_drops_the_state_of_a_deleted_session() {
    let rig = rig(vec![ProtocolEvent::Connected(Some(fixture_me()))], 0.5, 8);
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Working);
    runner.abort();
    rig.sessions.forget(&session);
    assert_eq!(rig.sessions.state(&session), SessionState::default());
}

fn stops(protocol: &FakeProtocol) -> usize {
    protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::Stop(_)))
        .count()
}

#[tokio::test]
async fn a_missed_start_deadline_stops_the_client_before_the_backoff() {
    let rig = rig_with_deadline(Vec::new(), 0.5, 8, Some(Duration::from_secs(10)));
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(stops(&rig.protocol), 0);
    rig.clock.advance(Duration::from_secs(10));
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Failed);
    assert_eq!(stops(&rig.protocol), 1);
    assert_eq!(starts(&rig.protocol), 1);
    runner.abort();
}

#[tokio::test]
async fn a_dropped_connection_stops_the_client_before_the_backoff() {
    let rig = rig(
        vec![
            ProtocolEvent::Connected(None),
            ProtocolEvent::Disconnected {
                reason: FailureReason::ConnectionLost,
            },
        ],
        0.5,
        8,
    );
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Failed);
    assert_eq!(stops(&rig.protocol), 1);
    assert_eq!(starts(&rig.protocol), 1);
    runner.abort();
}

#[tokio::test]
async fn a_store_error_leaves_the_state_in_memory_as_it_was() {
    let rig = rig(Vec::new(), 0.5, 8);
    let session = name("alpha");
    register(&rig.store, &session).await;
    rig.store.fail_next_writes(1);
    assert!(rig.sessions.mark_starting(&session).await.is_err());
    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Stopped, None)
    );
    rig.sessions.mark_starting(&session).await.unwrap();
    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Starting, None)
    );
}

#[tokio::test]
async fn a_store_error_in_the_loop_is_retried_with_backoff() {
    let rig = rig(vec![ProtocolEvent::Connected(None)], 0.5, 8);
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    rig.store.fail_next_writes(2);
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Stopped);
    rig.clock.advance(Duration::from_secs(1));
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Stopped);
    rig.clock.advance(Duration::from_secs(2));
    settle().await;
    assert_eq!(rig.sessions.state(&session).status, SessionStatus::Working);
    assert_eq!(stops(&rig.protocol), 0);
    runner.abort();
}

#[tokio::test]
async fn a_store_that_keeps_failing_stops_the_client_and_ends_the_loop() {
    let rig = rig(vec![ProtocolEvent::Connected(None)], 0.5, 8);
    rig.protocol.keep_events_open();
    let session = name("alpha");
    register(&rig.store, &session).await;
    rig.store.fail_next_writes(1_000);
    let runner = {
        let sessions = rig.sessions.clone();
        let session = session.clone();
        tokio::spawn(async move { sessions.run(&session).await })
    };
    for _ in 0..10 {
        rig.clock.advance(Duration::from_secs(10));
        settle().await;
    }
    assert!(runner.is_finished());
    assert!(runner.await.unwrap().is_err());
    assert_eq!(stops(&rig.protocol), 1);
    assert_ne!(rig.sessions.state(&session).status, SessionStatus::Working);
}

#[tokio::test]
async fn a_connection_that_drops_at_once_keeps_growing_the_backoff() {
    let rig = rig(
        vec![
            ProtocolEvent::Connected(None),
            ProtocolEvent::Disconnected {
                reason: FailureReason::ConnectionLost,
            },
        ],
        1.0,
        8,
    );
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;
    assert_eq!(starts(&rig.protocol), 1);

    rig.clock.advance(Duration::from_secs(2));
    settle().await;
    assert_eq!(starts(&rig.protocol), 2);

    rig.clock.advance(Duration::from_secs(2));
    settle().await;
    assert_eq!(starts(&rig.protocol), 2);

    rig.clock.advance(Duration::from_secs(2));
    settle().await;
    assert_eq!(starts(&rig.protocol), 3);
    runner.abort();
}

#[tokio::test]
async fn a_replaced_stream_ends_the_session_failed_and_is_not_retried() {
    let rig = rig(
        vec![
            ProtocolEvent::Connected(None),
            ProtocolEvent::Disconnected {
                reason: FailureReason::StreamReplaced,
            },
        ],
        0.0,
        8,
    );
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    settle().await;

    rig.clock.advance(Duration::from_hours(1));
    settle().await;

    assert_eq!(
        rig.sessions.state(&session),
        state(SessionStatus::Failed, Some(FailureReason::StreamReplaced))
    );
    assert_eq!(starts(&rig.protocol), 1);
    assert!(runner.is_finished());
}

#[tokio::test]
async fn a_failed_outbox_commit_in_the_loop_is_retried_and_counted() {
    let protocol = Arc::new(FakeProtocol::new(vec![
        ProtocolEvent::Connected(None),
        ProtocolEvent::Ack {
            id: fastwa_core::domain::MessageId::try_from("3EB0000000000020").unwrap(),
            chat: fastwa_core::domain::ChatId::try_from("628000000001@c.us").unwrap(),
            level: fastwa_core::port::AckLevel::Read,
        },
    ]));
    protocol.keep_events_open();
    let store = Arc::new(FakeSessionStore::default());
    let outbox = Arc::new(fastwa_tests::fakes::FakeOutbox::default());
    outbox.fail_next_commits(1);
    let clock = Arc::new(FakeClock::new(0));
    let sessions = Arc::new(
        Sessions::new(
            protocol.clone(),
            store.clone(),
            clock.clone(),
            Arc::new(FixedJitter(0.0)),
            8,
        )
        .with_outbox(outbox.clone()),
    );
    let session = name("alpha");
    register(&store, &session).await;
    let runner = {
        let (sessions, session) = (sessions.clone(), session.clone());
        tokio::spawn(async move { sessions.run(&session).await })
    };
    settle().await;

    assert_eq!(sessions.queue_failures(), 1);
    assert_eq!(outbox.pending().len(), 1);
    runner.abort();
}

#[tokio::test]
async fn a_session_stuck_in_the_store_does_not_hold_up_another() {
    let rig = rig(vec![ProtocolEvent::Connected(None)], 0.0, 8);
    rig.protocol.keep_events_open();
    let (alpha, beta) = (name("alpha"), name("beta"));
    register(&rig.store, &alpha).await;
    register(&rig.store, &beta).await;
    rig.store.hold_state_of("alpha");
    let first = run_in_background(&rig, &alpha);
    let second = run_in_background(&rig, &beta);
    settle().await;

    assert_eq!(rig.sessions.state(&beta).status, SessionStatus::Working);
    assert_eq!(rig.sessions.state(&alpha).status, SessionStatus::Stopped);

    rig.store.release_state();
    settle().await;
    assert_eq!(rig.sessions.state(&alpha).status, SessionStatus::Working);
    first.abort();
    second.abort();
}

#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_logout_writes_one_line_with_the_session_and_the_reason() {
    fastwa_tests::logs::see_every_callsite();
    let captured = Captured::default();
    let sink = captured.clone();
    let subscriber =
        fastwa_server::logging::subscriber(tracing::level_filters::LevelFilter::INFO, move || {
            sink.clone()
        });
    let _guard = tracing::subscriber::set_default(subscriber);
    let rig = rig(
        vec![
            ProtocolEvent::Connected(None),
            ProtocolEvent::LoggedOut {
                reason: FailureReason::Banned,
            },
        ],
        0.0,
        8,
    );
    let session = name("alpha");
    register(&rig.store, &session).await;
    let runner = run_in_background(&rig, &session);
    for _ in 0..400 {
        let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        if text.contains("session failed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    runner.abort();

    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains("session failed"))
        .expect("a line for the failure");
    assert!(line.contains("\"session\":\"alpha\""), "{line}");
    assert!(line.contains("\"reason\":\"banned\""), "{line}");
}
