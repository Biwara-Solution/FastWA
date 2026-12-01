use std::time::Duration;

use axum::http::{Method, StatusCode};
use fastwa_core::domain::{SessionName, SessionStatus};
use fastwa_core::port::{FailureReason, ProtocolEvent, SessionStore};
use fastwa_tests::fakes::Call;
use fastwa_tests::rig::{Rig, rig, rig_with};
use serde_json::{Value, json};

const HMAC_KEY: &str = "hmac-secret-for-alpha";
const HOOK: &str = "http://channels:8080/hooks/alpha";

fn name(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn body(session: &str, start: bool) -> Value {
    json!({
        "name": session,
        "start": start,
        "config": {
            "metadata": {"org": "1"},
            "webhooks": [{
                "url": HOOK,
                "events": ["message", "session.status"],
                "hmac": {"key": HMAC_KEY},
                "retries": {"policy": "exponential", "delaySeconds": 2, "attempts": 5},
            }],
        },
    })
}

async fn created(rig: &Rig, session: &str, start: bool) -> Value {
    let (status, reply) = rig.post("/api/v1/sessions", &body(session, start)).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    reply
}

async fn status_of(rig: &Rig, session: &str) -> String {
    let (status, reply) = rig.get(&format!("/api/v1/sessions/{session}")).await;
    assert_eq!(status, StatusCode::OK);
    reply["status"].as_str().unwrap().to_owned()
}

async fn stored_status(rig: &Rig, session: &str) -> SessionStatus {
    rig.store.get(&name(session)).await.unwrap().unwrap().status
}

async fn wait_until(rig: &Rig, what: &str, done: impl Fn(&[Call]) -> bool) {
    for _ in 0..200 {
        if done(&rig.protocol.calls()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} never happened: {:?}", rig.protocol.calls());
}

async fn wait_for_call(rig: &Rig, call: &Call) {
    wait_until(rig, &format!("{call:?}"), |calls| calls.contains(call)).await;
}

async fn wait_for_starts(rig: &Rig, count: usize) {
    wait_until(rig, "the start", |calls| {
        calls
            .iter()
            .filter(|call| matches!(call, Call::Start(_)))
            .count()
            >= count
    })
    .await;
}

#[tokio::test]
async fn create_answers_201_and_show_returns_the_same_session_without_secrets() {
    let rig = rig(false).await;
    let reply = created(&rig, "alpha", false).await;
    assert_eq!(reply["name"], "alpha");
    assert_eq!(reply["status"], "STOPPED");
    assert_eq!(reply["config"]["metadata"], json!({"org": "1"}));
    assert_eq!(
        reply["config"]["webhooks"][0]["events"],
        json!(["message", "session.status"])
    );
    assert_eq!(reply["config"]["webhooks"][0]["retries"]["delaySeconds"], 2);
    assert!(!reply.to_string().contains(HMAC_KEY));

    let (status, shown) = rig.get("/api/v1/sessions/alpha").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown, reply);

    let network = rig.store.session_network(&name("alpha")).unwrap().unwrap();
    assert_eq!(network.webhook_url.as_deref(), Some(HOOK));
    assert_eq!(network.webhook_hmac_key.unwrap().expose(), HMAC_KEY);
}

#[tokio::test]
async fn create_with_start_begins_starting_and_proxy_is_kept_sealed() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let mut request = body("alpha", true);
    request["config"]["proxy"] = json!({"server": "proxy.internal:1080", "username": "u"});
    let (status, reply) = rig.post("/api/v1/sessions", &request).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(reply["status"], "STARTING");
    wait_for_call(&rig, &Call::Start(name("alpha"))).await;
    assert_eq!(status_of(&rig, "alpha").await, "STARTING");
    assert!(!reply.to_string().contains("proxy.internal"));
    let proxy = rig.store.session_network(&name("alpha")).unwrap().unwrap();
    assert!(
        proxy
            .proxy
            .unwrap()
            .expose()
            .contains("proxy.internal:1080")
    );
}

#[tokio::test]
async fn a_second_session_with_one_name_is_409_and_leaves_the_first_alone() {
    let rig = rig(false).await;
    let first = created(&rig, "alpha", false).await;
    let mut other = body("alpha", false);
    other["config"]["metadata"] = json!({"org": "2"});
    let (status, reply) = rig.post("/api/v1/sessions", &other).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(reply["statusCode"], 409);
    assert_eq!(rig.get("/api/v1/sessions/alpha").await.1, first);
}

#[tokio::test]
async fn bad_requests_are_422_and_store_nothing() {
    let rig = rig(false).await;
    let mut off_list = body("alpha", false);
    off_list["config"]["webhooks"][0]["url"] = json!("http://evil.example/hook");
    let mut with_userinfo = body("alpha", false);
    with_userinfo["config"]["webhooks"][0]["url"] = json!("http://channels:8080@evil.example/");
    let mut two_hooks = body("alpha", false);
    let hook = two_hooks["config"]["webhooks"][0].clone();
    two_hooks["config"]["webhooks"] = json!([hook.clone(), hook]);
    let mut odd_event = body("alpha", false);
    odd_event["config"]["webhooks"][0]["events"] = json!(["group.join"]);
    let mut odd_policy = body("alpha", false);
    odd_policy["config"]["webhooks"][0]["retries"]["policy"] = json!("sometimes");
    let mut no_proxy_server = body("alpha", false);
    no_proxy_server["config"]["proxy"] = json!({"server": " "});
    for (label, request) in [
        ("off the allowlist", off_list),
        ("user info", with_userinfo),
        ("two webhooks", two_hooks),
        ("unknown event", odd_event),
        ("unknown policy", odd_policy),
        ("empty proxy", no_proxy_server),
        ("no name", json!({"config": {}})),
        ("bad name", json!({"name": "has space"})),
        ("reserved name", json!({"name": "import"})),
        ("name too long", json!({"name": "a".repeat(55)})),
        (
            "metadata not text",
            json!({"name": "alpha", "config": {"metadata": {"a": 1}}}),
        ),
    ] {
        let (status, reply) = rig.post("/api/v1/sessions", &request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{label}: {reply}");
        assert!(!reply.to_string().contains("evil.example"), "{label}");
    }
    assert_eq!(rig.get("/api/v1/sessions?all=true").await.1, json!([]));
}

#[tokio::test]
async fn a_session_named_like_a_route_prefix_still_reaches_its_own_routes() {
    let rig = rig(false).await;
    rig.working_session("webhooks").await;
    let (status, listed) = rig.get("/api/v1/webhooks/chats").await;
    assert_eq!(status, StatusCode::OK, "{listed}");
}

#[tokio::test]
async fn an_unknown_session_is_404_on_every_route_but_delete() {
    let rig = rig(false).await;
    for (method, path) in [
        (Method::GET, "/api/v1/sessions/ghost"),
        (Method::PUT, "/api/v1/sessions/ghost"),
        (Method::POST, "/api/v1/sessions/ghost/start"),
        (Method::POST, "/api/v1/sessions/ghost/stop"),
        (Method::POST, "/api/v1/sessions/ghost/restart"),
        (Method::POST, "/api/v1/sessions/ghost/logout"),
        (Method::GET, "/api/v1/sessions/ghost/capping"),
        (Method::GET, "/api/v1/sessions/not%20a%20name"),
    ] {
        let (status, _) = rig.call(method.clone(), path, Some(&json!({}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let (status, _) = rig
        .call(Method::DELETE, "/api/v1/sessions/ghost", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rig.protocol.calls().len(), 0);
}

#[tokio::test]
async fn list_hides_stopped_sessions_unless_all_is_true() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    created(&rig, "beta", false).await;
    created(&rig, "alpha", true).await;
    let (status, running) = rig.get("/api/v1/sessions").await;
    assert_eq!(status, StatusCode::OK);
    let names = |list: &Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&running), ["alpha"]);
    let (_, all) = rig.get("/api/v1/sessions?all=true").await;
    assert_eq!(names(&all), ["alpha", "beta"]);
    let (status, _) = rig.get("/api/v1/sessions?all=maybe").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn update_replaces_the_config_and_refuses_a_host_off_the_allowlist() {
    let rig = rig(false).await;
    created(&rig, "alpha", false).await;
    let change = json!({"config": {
        "metadata": {"org": "2"},
        "webhooks": [{"url": "http://channels:8080/hooks/new", "events": ["message.ack"]}],
    }});
    let (status, reply) = rig
        .call(Method::PUT, "/api/v1/sessions/alpha", Some(&change))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["config"]["metadata"], json!({"org": "2"}));
    assert_eq!(
        reply["config"]["webhooks"][0]["events"],
        json!(["message.ack"])
    );
    let network = rig.store.session_network(&name("alpha")).unwrap().unwrap();
    assert_eq!(
        network.webhook_url.as_deref(),
        Some("http://channels:8080/hooks/new")
    );
    assert!(network.webhook_hmac_key.is_none());

    let (status, unchanged) = rig
        .call(Method::PUT, "/api/v1/sessions/alpha", Some(&json!({})))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged, reply);

    let off_list = json!({"config": {"webhooks": [{"url": "http://evil.example/", "events": []}]}});
    let (status, _) = rig
        .call(Method::PUT, "/api/v1/sessions/alpha", Some(&off_list))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(rig.get("/api/v1/sessions/alpha").await.1, reply);
}

#[tokio::test]
async fn start_stop_restart_and_logout_drive_the_protocol() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let alpha = name("alpha");
    created(&rig, "alpha", false).await;

    let (status, started) = rig.post("/api/v1/sessions/alpha/start", &json!({})).await;
    assert_eq!(
        (status, started["status"].as_str()),
        (StatusCode::CREATED, Some("STARTING"))
    );
    wait_for_call(&rig, &Call::Start(alpha.clone())).await;
    rig.post("/api/v1/sessions/alpha/start", &json!({})).await;

    let (status, stopped) = rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    assert_eq!(
        (status, stopped["status"].as_str()),
        (StatusCode::CREATED, Some("STOPPED"))
    );
    assert_eq!(status_of(&rig, "alpha").await, "STOPPED");

    let (_, restarted) = rig.post("/api/v1/sessions/alpha/restart", &json!({})).await;
    assert_eq!(restarted["status"], "STARTING");
    wait_for_starts(&rig, 2).await;
    let (_, logged_out) = rig.post("/api/v1/sessions/alpha/logout", &json!({})).await;
    assert_eq!(logged_out["status"], "STARTING");
    wait_for_starts(&rig, 3).await;
    rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    let (_, idle_logout) = rig.post("/api/v1/sessions/alpha/logout", &json!({})).await;
    assert_eq!(idle_logout["status"], "STOPPED");

    let calls = rig.protocol.calls();
    let starts = calls.iter().filter(|c| matches!(c, Call::Start(_))).count();
    let logouts = calls
        .iter()
        .filter(|c| matches!(c, Call::Logout(_)))
        .count();
    assert_eq!((starts, logouts), (3, 2));
}

#[tokio::test]
async fn logout_reaches_the_protocol_while_the_session_is_still_running() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let alpha = name("alpha");
    created(&rig, "alpha", true).await;
    wait_for_call(&rig, &Call::Start(alpha.clone())).await;
    let (status, _) = rig.post("/api/v1/sessions/alpha/logout", &json!({})).await;
    assert_eq!(status, StatusCode::CREATED);
    let calls = rig.protocol.calls();
    let logout = calls.iter().position(|c| *c == Call::Logout(alpha.clone()));
    let stop = calls.iter().position(|c| *c == Call::Stop(alpha.clone()));
    assert!(logout < stop, "{calls:?}");
}

#[tokio::test]
async fn a_failed_logout_answers_502_and_leaves_a_running_session_running() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let alpha = name("alpha");
    created(&rig, "alpha", true).await;
    wait_for_call(&rig, &Call::Start(alpha.clone())).await;
    rig.protocol.fail_logout();
    let (status, _) = rig.post("/api/v1/sessions/alpha/logout", &json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(status_of(&rig, "alpha").await, "STARTING");
    wait_for_starts(&rig, 2).await;
}

#[tokio::test]
async fn delete_stops_logs_out_and_removes_the_session() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let alpha = name("alpha");
    created(&rig, "alpha", true).await;
    wait_for_call(&rig, &Call::Start(alpha.clone())).await;
    let (status, _) = rig
        .call(Method::DELETE, "/api/v1/sessions/alpha", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let calls = rig.protocol.calls();
    assert!(calls.contains(&Call::Stop(alpha.clone())));
    assert!(calls.contains(&Call::Logout(alpha.clone())));
    assert_eq!(
        rig.get("/api/v1/sessions/alpha").await.0,
        StatusCode::NOT_FOUND
    );
    assert!(rig.store.session_network(&alpha).unwrap().is_none());
    let (again, _) = rig
        .call(Method::DELETE, "/api/v1/sessions/alpha", None)
        .await;
    assert_eq!(again, StatusCode::OK);
    created(&rig, "alpha", false).await;
}

#[tokio::test]
async fn a_protocol_refusal_is_502() {
    let rig = rig(false).await;
    created(&rig, "alpha", false).await;
    rig.protocol.refuse_every_call_with(463);
    let (status, reply) = rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(reply["message"].as_str().unwrap().contains("463"));
}

#[tokio::test]
async fn capping_reports_no_cap() {
    let rig = rig(false).await;
    created(&rig, "alpha", false).await;
    let (status, reply) = rig.get("/api/v1/sessions/alpha/capping").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["cappingStatus"], "NONE");
    assert_eq!(reply["totalQuota"], -1);
    assert_eq!(reply["usedQuota"], 0);
    assert!(reply["cycleEnd"].is_null());
}

#[tokio::test]
async fn shutdown_closes_every_running_session_and_keeps_its_status_in_the_store() {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    rig.protocol.hold_starts();
    created(&rig, "beta", true).await;
    wait_for_starts(&rig, 2).await;
    fastwa_server::supervisor::stop_all(&rig.state).await;
    let calls = rig.protocol.calls();
    assert!(calls.contains(&Call::Stop(name("alpha"))));
    assert!(calls.contains(&Call::Stop(name("beta"))));
    assert_eq!(stored_status(&rig, "alpha").await, SessionStatus::Working);
    assert_eq!(stored_status(&rig, "beta").await, SessionStatus::Starting);
}

#[tokio::test]
async fn an_explicit_stop_stores_stopped() {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    let (status, _) = rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(stored_status(&rig, "alpha").await, SessionStatus::Stopped);
}

#[tokio::test]
async fn a_failed_session_reports_its_reason_until_it_leaves_failed() {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    let (_, working) = rig.get("/api/v1/sessions/alpha").await;
    assert!(working.get("reason").is_none());

    rig.protocol
        .emit(
            &name("alpha"),
            ProtocolEvent::Disconnected {
                reason: FailureReason::ProxyUnreachable,
            },
        )
        .await;
    let mut shown = Value::Null;
    for _ in 0..200 {
        shown = rig.get("/api/v1/sessions/alpha").await.1;
        if shown["status"] == "FAILED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(shown["status"], "FAILED");
    assert_eq!(shown["reason"], "proxy_unreachable");
    let (_, list) = rig.get("/api/v1/sessions").await;
    assert_eq!(list[0]["reason"], "proxy_unreachable");

    let (_, stopped) = rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;
    assert_eq!(stopped["status"], "STOPPED");
    assert!(stopped.get("reason").is_none());
}

#[tokio::test]
async fn a_slow_stop_holds_up_its_own_session_and_no_other() {
    let rig = rig(false).await;
    created(&rig, "alpha", false).await;
    created(&rig, "beta", false).await;
    let empty = json!({});
    rig.protocol.hold_stops();
    let stopping = rig.post("/api/v1/sessions/alpha/stop", &empty);
    tokio::pin!(stopping);
    tokio::select! {
        biased;
        _ = &mut stopping => panic!("the stop of alpha finished while its protocol call was held"),
        () = async {
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    let beta = async {
        tokio::time::timeout(
            Duration::from_secs(5),
            rig.post("/api/v1/sessions/beta/start", &empty),
        )
        .await
    };
    tokio::select! {
        _ = &mut stopping => panic!("the stop of alpha finished while its protocol call was held"),
        started = beta => {
            let (status, _) = started.expect("beta waited for the lock of alpha");
            assert_eq!(status, StatusCode::CREATED);
        }
    }
    let alpha_again = async {
        tokio::time::timeout(
            Duration::from_millis(300),
            rig.post("/api/v1/sessions/alpha/start", &empty),
        )
        .await
    };
    tokio::select! {
        _ = &mut stopping => panic!("the stop of alpha finished while its protocol call was held"),
        waited = alpha_again => assert!(waited.is_err(), "alpha started during its own stop"),
    }
    rig.protocol.release_stops();
    let (status, _) = stopping.await;
    assert_eq!(status, StatusCode::CREATED);
}

fn position(calls: &[Call], wanted: &Call) -> usize {
    calls.iter().position(|call| call == wanted).unwrap()
}

#[tokio::test]
async fn stopping_a_session_waits_for_its_loop_to_end_before_it_stops_the_client() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let alpha = name("alpha");
    created(&rig, "alpha", true).await;
    wait_for_call(&rig, &Call::Start(alpha.clone())).await;

    let (status, _) = rig.post("/api/v1/sessions/alpha/stop", &json!({})).await;

    assert_eq!(status, StatusCode::CREATED);
    let calls = rig.protocol.calls();
    assert!(
        position(&calls, &Call::StartDropped(alpha.clone())) < position(&calls, &Call::Stop(alpha))
    );
}

#[tokio::test]
async fn shutdown_waits_for_each_loop_to_end_before_it_stops_the_client() {
    let rig = rig(false).await;
    rig.protocol.hold_starts();
    let beta = name("beta");
    created(&rig, "beta", true).await;
    wait_for_call(&rig, &Call::Start(beta.clone())).await;

    fastwa_server::supervisor::stop_all(&rig.state).await;

    let calls = rig.protocol.calls();
    assert!(
        position(&calls, &Call::StartDropped(beta.clone())) < position(&calls, &Call::Stop(beta))
    );
}

#[tokio::test]
async fn shutdown_stops_many_sessions_side_by_side_inside_the_window() {
    let rig = rig_with(false, &[("FASTWA_CONCURRENT_STARTS", "64")]).await;
    rig.protocol.hold_starts();
    for number in 0..32 {
        created(&rig, &format!("s{number}"), true).await;
    }
    wait_for_starts(&rig, 32).await;
    rig.protocol
        .slow_stops(std::time::Duration::from_millis(100));
    let began = std::time::Instant::now();

    fastwa_server::supervisor::stop_all(&rig.state).await;

    assert!(
        began.elapsed() < std::time::Duration::from_millis(1500),
        "{:?}",
        began.elapsed()
    );
    let stopped = rig
        .protocol
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::Stop(_)))
        .count();
    assert_eq!(stopped, 32);
}

#[tokio::test]
async fn a_logout_after_the_phone_unlinked_the_device_leaves_the_session_stopped() {
    let rig = rig(false).await;
    rig.protocol.keep_events_open();
    created(&rig, "alpha", true).await;
    rig.wait_working("alpha").await;
    rig.protocol
        .emit(
            &name("alpha"),
            fastwa_core::port::ProtocolEvent::LoggedOut {
                reason: fastwa_core::port::FailureReason::LoggedOut,
            },
        )
        .await;
    for _ in 0..200 {
        if status_of(&rig, "alpha").await == "FAILED" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(status_of(&rig, "alpha").await, "FAILED");

    let (status, _) = rig.post("/api/v1/sessions/alpha/logout", &json!({})).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(status_of(&rig, "alpha").await, "STOPPED");
}

#[tokio::test]
async fn deleting_a_session_empties_its_signal_state_even_when_the_logout_fails() {
    use fastwa_core::port::{SignalState, StateOp};
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    rig.store
        .apply(
            &name("alpha"),
            vec![StateOp::Put {
                kind: "session",
                key: "a@s".to_owned(),
                value: b"one".to_vec(),
            }],
        )
        .await
        .unwrap();
    rig.protocol.fail_logout();

    let (status, _) = rig
        .call(axum::http::Method::DELETE, "/api/v1/sessions/alpha", None)
        .await;

    assert_eq!(status, StatusCode::OK);
    let left: i64 = rusqlite::Connection::open(rig.dir.path().join("fastwa.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM signal_state", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}
