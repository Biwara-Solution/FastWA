use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::harness::{Api, Receiver, docker, env, env_number, env_or, wait_until};

const KILLS: usize = 10;
const MIN_GAP: Duration = Duration::from_secs(30);

fn recent_ids(api: &Api, session: &str, chat: &str) -> HashSet<String> {
    match api.get(&format!(
        "/api/v1/{session}/chats/{chat}/messages?limit=100"
    )) {
        Some((200, Value::Array(messages))) => messages
            .iter()
            .filter_map(|message| message["id"].as_str().map(str::to_owned))
            .collect(),
        _ => HashSet::new(),
    }
}

fn webhook_points_at_receiver(api: &Api, session: &str, url: &str) -> bool {
    api.session(session).is_some_and(|body| {
        let hook = &body["config"]["webhooks"][0];
        hook["url"] == url
            && hook["events"]
                .as_array()
                .is_some_and(|events| events.iter().any(|e| e == "message" || e == "message.any"))
    })
}

#[test]
#[ignore = "drives a live container and needs a person to send messages, see docs/drills.md"]
fn no_inbound_message_is_lost_across_ten_kills() {
    let api = Api::from_env();
    let container = env("FASTWA_DRILL_CONTAINER");
    let session = env("FASTWA_DRILL_SESSION");
    let chat = env("FASTWA_DRILL_CHAT");
    let port = u16::try_from(env_number("FASTWA_DRILL_RECEIVER_PORT", 18080)).unwrap();
    let webhook_url = env_or(
        "FASTWA_DRILL_WEBHOOK_URL",
        &format!("http://host.docker.internal:{port}/hook"),
    );
    let human_wait = Duration::from_secs(env_number("FASTWA_DRILL_HUMAN_SECONDS", 180));
    let restart_wait = Duration::from_secs(env_number("FASTWA_DRILL_RESTART_SECONDS", 180));
    let delivery_wait = Duration::from_secs(env_number("FASTWA_DRILL_DELIVERY_SECONDS", 900));

    assert!(
        webhook_points_at_receiver(&api, &session, &webhook_url),
        "the session's webhook must be {webhook_url} with the event message or message.any"
    );
    assert!(api.is_working(&session), "the session must be WORKING");

    let receiver = Receiver::start(port);
    let mut known = recent_ids(&api, &session, &chat);
    let mut seen = HashSet::new();
    let mut last_prompt: Option<Instant> = None;

    for round in 1..=KILLS {
        if let Some(at) = last_prompt {
            std::thread::sleep(MIN_GAP.saturating_sub(at.elapsed()));
        }
        receiver.reject(true);
        println!("round {round} of {KILLS}: send one message to your own chat now");
        last_prompt = Some(Instant::now());

        let arrived = wait_until(human_wait, || {
            let fresh: Vec<String> = recent_ids(&api, &session, &chat)
                .difference(&known)
                .cloned()
                .collect();
            known.extend(fresh.iter().cloned());
            seen.extend(fresh.iter().cloned());
            !fresh.is_empty()
        });
        assert!(arrived, "round {round}: no message reached the session");

        docker(&["kill", "-s", "KILL", &container]);
        docker(&["start", &container]);
        assert!(
            wait_until(restart_wait, || api.is_working(&session)),
            "round {round}: the session did not return to WORKING"
        );
        receiver.reject(false);
    }

    seen.extend(
        recent_ids(&api, &session, &chat)
            .difference(&known)
            .cloned(),
    );

    let everything_delivered =
        wait_until(delivery_wait, || seen.is_subset(&receiver.delivered_ids()));
    let delivered = receiver.delivered_ids();
    let lost = seen.difference(&delivered).count();
    assert!(
        everything_delivered,
        "{lost} of {} messages never reached the receiver",
        seen.len()
    );

    let mut event_ids: HashMap<(String, String), HashSet<String>> = HashMap::new();
    let mut accepted: HashMap<String, usize> = HashMap::new();
    for delivery in receiver.deliveries() {
        event_ids
            .entry((delivery.event, delivery.message_id))
            .or_default()
            .insert(delivery.event_id.clone());
        *accepted.entry(delivery.event_id).or_default() += 1;
    }
    assert!(
        event_ids.values().all(|ids| ids.len() == 1),
        "one inbound message got more than one event id"
    );
    assert!(
        accepted.values().all(|count| *count <= KILLS + 1),
        "an event was accepted more often than the kills allow"
    );
}
