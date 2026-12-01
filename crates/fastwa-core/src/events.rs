use std::fmt::Write;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::domain::{ChatId, MessageId, SessionName, SessionStatus};
use crate::group_events;
use crate::port::{
    AckLevel, FailureReason, Me, MediaRef, OutboxEvent, PresenceState, ProtocolEvent, Redacted,
    UnixMillis,
};

pub const ENGINE: &str = "FASTWA";
const EVENT_ID_DIGITS: usize = 26;
const PHONE_SOURCE: &str = "app";

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

pub(crate) fn wire_message_id(from_me: bool, chat: &ChatId, id: &MessageId) -> String {
    format!("{from_me}_{chat}_{id}")
}

pub(crate) fn digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    let mut text = hex(hasher.finalize().as_slice());
    text.truncate(EVENT_ID_DIGITS);
    text
}

pub(crate) fn millis(secs: u64) -> UnixMillis {
    secs.saturating_mul(1000)
}

pub const EVENT_NAMES: [&str; 18] = [
    "message.ack.group",
    "message.waiting",
    "group.v2.join",
    "group.v2.leave",
    "group.v2.participants",
    "group.v2.update",
    "call.received",
    "call.accepted",
    "call.rejected",
    "chat.archive",
    "message",
    "message.any",
    "message.ack",
    "message.edited",
    "message.revoked",
    "message.reaction",
    "presence.update",
    "session.status",
];

fn sides<'a>(
    from_me: bool,
    chat: &'a ChatId,
    me: Option<&'a Me>,
) -> (Option<&'a str>, Option<&'a str>) {
    let own = me.map(|me| me.id.as_str());
    if from_me {
        (own, Some(chat.as_str()))
    } else {
        (Some(chat.as_str()), own)
    }
}

fn chat_of(event: &ProtocolEvent) -> Option<&ChatId> {
    match event {
        ProtocolEvent::Message { chat, .. }
        | ProtocolEvent::Ack { chat, .. }
        | ProtocolEvent::Edited { chat, .. }
        | ProtocolEvent::Revoked { chat, .. }
        | ProtocolEvent::Reaction { chat, .. }
        | ProtocolEvent::MessageWaiting { chat, .. }
        | ProtocolEvent::Presence { chat, .. } => Some(chat),
        _ => None,
    }
}

pub(crate) fn envelope(
    session: &SessionName,
    me: Option<&Me>,
    chat: Option<&ChatId>,
    event: &str,
    key_digest: &str,
    timestamp: UnixMillis,
    payload: &Value,
) -> OutboxEvent {
    let key = format!("evt_{key_digest}");
    let mut body = json!({
        "id": key,
        "timestamp": timestamp,
        "event": event,
        "session": session.as_str(),
        "engine": ENGINE,
        "payload": payload,
    });
    if let Some(me) = me {
        body["me"] = json!({"id": me.id.as_str(), "pushName": me.push_name.expose()});
    }
    OutboxEvent {
        session: session.clone(),
        chat: chat.cloned(),
        event: event.to_owned(),
        key,
        body: Redacted::new(body.to_string()),
    }
}

struct Content<'a> {
    body: &'a str,
    media: Option<&'a MediaRef>,
    sender: Option<(&'a ChatId, &'a str)>,
}

pub(crate) fn message_payload(
    me: Option<&Me>,
    from_me: bool,
    chat: &ChatId,
    id: &MessageId,
    timestamp_secs: u64,
    body: &str,
    media: Option<&MediaRef>,
) -> Value {
    let (from, to) = sides(from_me, chat, me);
    let mut payload = json!({
        "id": wire_message_id(from_me, chat, id),
        "timestamp": timestamp_secs,
        "from": from,
        "to": to,
        "fromMe": from_me,
        "body": body,
        "hasMedia": media.is_some(),
    });
    if let Some(media) = media {
        payload["media"] = media.url.as_ref().map_or(
            Value::Null,
            |url| json!({"url": url, "mimetype": media.mimetype, "filename": media.file_name}),
        );
    }
    if from_me {
        payload["source"] = json!(PHONE_SOURCE);
    }
    payload
}

pub(crate) fn ack_number(level: AckLevel) -> (u8, &'static str) {
    match level {
        AckLevel::Server => (1, "SERVER"),
        AckLevel::Device => (2, "DEVICE"),
        AckLevel::Read => (3, "READ"),
        AckLevel::Played => (4, "PLAYED"),
    }
}

fn presence_name(state: PresenceState) -> &'static str {
    match state {
        PresenceState::Offline => "offline",
        PresenceState::Online => "online",
        PresenceState::Typing => "typing",
        PresenceState::Recording => "recording",
        PresenceState::Paused => "paused",
    }
}

fn message_events(
    session: &SessionName,
    me: Option<&Me>,
    id: &MessageId,
    chat: &ChatId,
    from_me: bool,
    timestamp_secs: u64,
    content: &Content<'_>,
) -> Vec<OutboxEvent> {
    let mut payload = message_payload(
        me,
        from_me,
        chat,
        id,
        timestamp_secs,
        content.body,
        content.media,
    );
    if let Some((participant, push_name)) = content.sender {
        payload["participant"] = json!(participant.as_str());
        if !push_name.is_empty() {
            payload["_data"] = json!({"notifyName": push_name});
        }
    }
    let names: &[&str] = if from_me {
        &["message.any"]
    } else {
        &["message", "message.any"]
    };
    names
        .iter()
        .map(|event| {
            let key = digest(&[session.as_str(), event, chat.as_str(), id.as_str()]);
            envelope(
                session,
                me,
                Some(chat),
                event,
                &key,
                millis(timestamp_secs),
                &payload,
            )
        })
        .collect()
}

fn ack_events(
    session: &SessionName,
    me: Option<&Me>,
    id: &MessageId,
    chat: &ChatId,
    level: AckLevel,
    now: UnixMillis,
) -> Vec<OutboxEvent> {
    let (ack, ack_name) = ack_number(level);
    let payload = json!({
        "id": wire_message_id(true, chat, id),
        "from": chat.as_str(),
        "to": null,
        "participant": null,
        "fromMe": true,
        "ack": ack,
        "ackName": ack_name,
    });
    let key = digest(&[
        session.as_str(),
        "message.ack",
        chat.as_str(),
        id.as_str(),
        ack_name,
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.ack",
        &key,
        now,
        &payload,
    )]
}

fn edited_events(
    session: &SessionName,
    me: Option<&Me>,
    id: &MessageId,
    chat: &ChatId,
    from_me: bool,
    timestamp_secs: u64,
    text: &str,
) -> Vec<OutboxEvent> {
    let mut payload = message_payload(me, from_me, chat, id, timestamp_secs, text, None);
    payload["editedMessageId"] = json!(id.as_str());
    let key = digest(&[
        session.as_str(),
        "message.edited",
        chat.as_str(),
        id.as_str(),
        &timestamp_secs.to_string(),
        text,
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.edited",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

fn revoked_events(
    session: &SessionName,
    me: Option<&Me>,
    id: &MessageId,
    chat: &ChatId,
    from_me: bool,
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let payload = json!({
        "after": message_payload(me, from_me, chat, id, timestamp_secs, "", None),
        "before": null,
        "revokedMessageId": id.as_str(),
    });
    let key = digest(&[
        session.as_str(),
        "message.revoked",
        chat.as_str(),
        id.as_str(),
        &timestamp_secs.to_string(),
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.revoked",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

fn reaction_events(
    session: &SessionName,
    me: Option<&Me>,
    id: &MessageId,
    chat: &ChatId,
    reaction: (bool, bool, u64, &str),
) -> Vec<OutboxEvent> {
    let (from_me, target_from_me, timestamp_secs, emoji) = reaction;
    let key = digest(&[
        session.as_str(),
        "message.reaction",
        chat.as_str(),
        id.as_str(),
        &timestamp_secs.to_string(),
        emoji,
        if from_me { "me" } else { "peer" },
    ]);
    let (from, to) = sides(from_me, chat, me);
    let payload = json!({
        "id": format!("{from_me}_{chat}_{key}"),
        "timestamp": timestamp_secs,
        "from": from,
        "to": to,
        "fromMe": from_me,
        "reaction": {
            "text": emoji,
            "messageId": wire_message_id(target_from_me, chat, id),
        },
    });
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.reaction",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

fn presence_events(
    session: &SessionName,
    me: Option<&Me>,
    chat: &ChatId,
    state: PresenceState,
    now: UnixMillis,
) -> Vec<OutboxEvent> {
    let state_name = presence_name(state);
    let payload = json!({
        "id": chat.as_str(),
        "presences": [{
            "participant": chat.as_str(),
            "lastKnownPresence": state_name,
            "lastSeen": null,
        }],
    });
    let key = digest(&[
        session.as_str(),
        "presence.update",
        chat.as_str(),
        state_name,
        &now.to_string(),
    ]);
    vec![envelope(
        session,
        me,
        None,
        "presence.update",
        &key,
        now,
        &payload,
    )]
}

#[must_use]
pub fn outbox_events(
    session: &SessionName,
    event: &ProtocolEvent,
    now: UnixMillis,
    me: Option<&Me>,
) -> Vec<OutboxEvent> {
    if chat_of(event).is_some_and(|chat| !chat.is_direct()) {
        return Vec::new();
    }
    match event {
        ProtocolEvent::Message {
            id,
            chat,
            from_me,
            timestamp_secs,
            text,
            media,
        } => message_events(
            session,
            me,
            id,
            chat,
            *from_me,
            *timestamp_secs,
            &Content {
                body: text.as_ref().map_or("", Redacted::expose),
                media: media.as_ref(),
                sender: None,
            },
        ),
        ProtocolEvent::GroupMessage {
            id,
            chat,
            participant,
            from_me,
            timestamp_secs,
            text,
            push_name,
        } => message_events(
            session,
            me,
            id,
            chat,
            *from_me,
            *timestamp_secs,
            &Content {
                body: text.expose(),
                media: None,
                sender: Some((participant, push_name.expose())),
            },
        ),
        ProtocolEvent::Ack { id, chat, level } => ack_events(session, me, id, chat, *level, now),
        ProtocolEvent::Edited {
            id,
            chat,
            from_me,
            timestamp_secs,
            text,
        } => edited_events(
            session,
            me,
            id,
            chat,
            *from_me,
            *timestamp_secs,
            text.expose(),
        ),
        ProtocolEvent::Revoked {
            id,
            chat,
            from_me,
            timestamp_secs,
        } => revoked_events(session, me, id, chat, *from_me, *timestamp_secs),
        ProtocolEvent::Reaction {
            id,
            chat,
            from_me,
            target_from_me,
            timestamp_secs,
            emoji,
        } => reaction_events(
            session,
            me,
            id,
            chat,
            (*from_me, *target_from_me, *timestamp_secs, emoji),
        ),
        ProtocolEvent::Presence { chat, state } => presence_events(session, me, chat, *state, now),
        other => group_events::outbox(session, other, now, me),
    }
}

#[must_use]
pub fn status_event(
    session: &SessionName,
    status: SessionStatus,
    now: UnixMillis,
    me: Option<&Me>,
    reason: Option<FailureReason>,
) -> OutboxEvent {
    let mut payload = json!({
        "name": session.as_str(),
        "status": status,
        "statuses": [{"status": status, "timestamp": now}],
    });
    if let Some(reason) = reason {
        payload["reason"] = json!(reason);
    }
    let key = digest(&[
        session.as_str(),
        "session.status",
        &now.to_string(),
        &payload["status"].to_string(),
    ]);
    envelope(session, me, None, "session.status", &key, now, &payload)
}
