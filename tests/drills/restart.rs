use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::harness::{Api, docker, env, env_number, memory_mib, wait_until};

#[test]
#[ignore = "drives a live container, see docs/drills.md"]
fn restart_with_every_session_connected_stays_under_the_memory_limit() {
    let api = Api::from_env();
    let container = env("FASTWA_DRILL_CONTAINER");
    let limit_mib = env_number("FASTWA_DRILL_RSS_LIMIT_MB", 384);
    let ready_wait = Duration::from_secs(env_number("FASTWA_DRILL_RESTART_SECONDS", 180));
    let reconnect_wait = Duration::from_secs(env_number("FASTWA_DRILL_RECONNECT_SECONDS", 600));

    let names: Vec<String> = api
        .session_names()
        .into_iter()
        .filter(|name| api.is_working(name))
        .collect();
    assert!(!names.is_empty(), "no session is WORKING, start them first");

    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let stop = Arc::clone(&stop);
        let container = container.clone();
        thread::spawn(move || {
            let mut peak = 0.0_f64;
            while !stop.load(Ordering::SeqCst) {
                peak = peak.max(memory_mib(&container).unwrap_or(0.0));
                thread::sleep(Duration::from_secs(2));
            }
            peak
        })
    };

    docker(&["restart", &container]);
    assert!(
        wait_until(ready_wait, || api.is_ready()),
        "the worker never became ready"
    );
    for name in &names {
        if !api.is_working(name) {
            api.post(&format!("/api/v1/sessions/{name}/start"));
        }
    }
    let back = wait_until(reconnect_wait, || {
        names.iter().all(|name| api.is_working(name))
    });
    thread::sleep(Duration::from_secs(10));
    stop.store(true, Ordering::SeqCst);
    let peak = sampler.join().unwrap();

    assert!(back, "not every session returned to WORKING in time");
    println!(
        "{} sessions, peak {peak:.1} MiB, limit {limit_mib} MiB",
        names.len()
    );
    assert!(peak > 0.0, "docker stats gave no reading");
    assert!(
        peak <= f64::from(u32::try_from(limit_mib).unwrap_or(u32::MAX)),
        "peak memory {peak:.1} MiB is over {limit_mib} MiB"
    );
}
