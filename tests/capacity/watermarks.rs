use axum::http::StatusCode;
use fastwa_tests::rig::{Rig, rig};
use serde_json::{Value, json};

async fn create(rig: &Rig, name: &str) -> (StatusCode, Value) {
    rig.post("/api/v1/sessions", &json!({"name": name})).await
}

#[tokio::test]
async fn below_every_mark_the_worker_takes_sessions_and_is_ready() {
    let rig = rig(false).await;
    assert_eq!(create(&rig, "alpha").await.0, StatusCode::CREATED);
    assert_eq!(
        rig.get("/readyz").await,
        (StatusCode::OK, json!({"status": "ready"}))
    );
    let (status, load) = rig.get("/api/v1/server/load").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(load["accepting"], true);
    assert_eq!(load["acknowledging"], true);
    assert_eq!(load["draining"], false);
}

#[tokio::test]
async fn at_80_percent_of_the_memory_limit_new_sessions_get_503_and_readyz_turns_false() {
    let rig = rig(false).await;
    create(&rig, "alpha").await;
    rig.stats.set_memory(799, 1_000);
    assert_eq!(create(&rig, "beta").await.0, StatusCode::CREATED);

    rig.stats.set_memory(800, 1_000);
    let (status, body) = create(&rig, "gamma").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["statusCode"], 503);
    assert_eq!(
        rig.get("/api/v1/sessions/gamma").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rig.get("/readyz").await,
        (StatusCode::SERVICE_UNAVAILABLE, json!({"status": "full"}))
    );
    let (_, load) = rig.get("/api/v1/server/load").await;
    assert_eq!(load["accepting"], false);
    assert_eq!(load["acknowledging"], true);
    assert_eq!(load["memory"]["usedPercent"], 80);

    assert_eq!(rig.get("/api/v1/sessions/alpha").await.0, StatusCode::OK);
    let (status, _) = rig.post("/api/v1/sessions/alpha/start", &json!({})).await;
    assert_eq!(status, StatusCode::CREATED);

    rig.stats.set_memory(700, 1_000);
    assert_eq!(create(&rig, "gamma").await.0, StatusCode::CREATED);
    assert_eq!(rig.get("/readyz").await.0, StatusCode::OK);
}

#[tokio::test]
async fn at_85_percent_of_the_disk_new_sessions_get_503_but_inbound_is_still_acknowledged() {
    let rig = rig(false).await;
    rig.stats.set_disk(849, 1_000);
    assert_eq!(create(&rig, "alpha").await.0, StatusCode::CREATED);

    rig.stats.set_disk(850, 1_000);
    assert_eq!(
        create(&rig, "beta").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(rig.get("/readyz").await.0, StatusCode::SERVICE_UNAVAILABLE);
    let (_, load) = rig.get("/api/v1/server/load").await;
    assert_eq!(load["accepting"], false);
    assert_eq!(load["acknowledging"], true);
    assert!(rig.state.capacity.acknowledging());
}

#[tokio::test]
async fn at_95_percent_of_the_disk_inbound_messages_are_not_acknowledged() {
    let rig = rig(false).await;
    rig.stats.set_disk(949, 1_000);
    rig.get("/api/v1/server/load").await;
    assert!(rig.state.capacity.acknowledging());

    rig.stats.set_disk(950, 1_000);
    let (_, load) = rig.get("/api/v1/server/load").await;
    assert_eq!(load["acknowledging"], false);
    assert_eq!(load["accepting"], false);
    assert!(!rig.state.capacity.acknowledging());

    rig.stats.set_disk(900, 1_000);
    rig.get("/api/v1/server/load").await;
    assert!(rig.state.capacity.acknowledging());
}

#[tokio::test]
async fn the_load_report_counts_sessions_by_status_and_shows_each_budget() {
    let rig = rig(false).await;
    rig.working_session("alpha").await;
    create(&rig, "beta").await;
    create(&rig, "gamma").await;
    rig.stats.set_memory(250, 1_000);
    rig.stats.set_disk(400, 800);
    let (status, load) = rig.get("/api/v1/server/load").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        load["sessions"],
        json!({"STOPPED": 2, "STARTING": 0, "SCAN_QR_CODE": 0, "WORKING": 1, "FAILED": 0})
    );
    assert_eq!(load["rssBytes"], 50_000);
    assert_eq!(
        load["memory"],
        json!({"usedBytes": 250, "limitBytes": 1_000, "usedPercent": 25})
    );
    assert_eq!(
        load["disk"],
        json!({"usedBytes": 400, "limitBytes": 800, "usedPercent": 50})
    );
}

#[tokio::test]
async fn a_draining_worker_is_not_ready_and_takes_no_new_sessions() {
    let rig = rig(false).await;
    rig.state.capacity.begin_drain();
    assert_eq!(
        rig.get("/readyz").await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"status": "draining"})
        )
    );
    assert_eq!(
        create(&rig, "alpha").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(rig.get("/api/v1/server/load").await.1["draining"], true);
}

#[tokio::test]
async fn when_the_stats_source_fails_the_last_decision_stands() {
    let rig = rig(false).await;
    rig.stats.set_memory(900, 1_000);
    assert_eq!(
        create(&rig, "alpha").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    rig.stats.fail(true);
    assert_eq!(
        create(&rig, "alpha").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(rig.get("/readyz").await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        rig.get("/api/v1/server/load").await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    rig.stats.fail(false);
    rig.stats.set_memory(100, 1_000);
    assert_eq!(create(&rig, "alpha").await.0, StatusCode::CREATED);
}
