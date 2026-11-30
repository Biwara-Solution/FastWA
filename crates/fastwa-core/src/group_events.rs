use serde_json::{Value, json};

use crate::directory::{DirectoryChange, LabelRow, color_hex};
use crate::domain::{ChatId, MessageId, SessionName};
use crate::events::{ack_number, digest, envelope, message_payload, millis, wire_message_id};
use crate::groups::GroupSetting;
use crate::port::{
    AckLevel, CallKind, GroupEdit, Me, MemberChange, OutboxEvent, ProtocolEvent, UnixMillis,
};

fn change_name(change: MemberChange) -> &'static str {
    match change {
        MemberChange::Join => "join",
        MemberChange::Leave => "leave",
        MemberChange::Promote => "promote",
        MemberChange::Demote => "demote",
    }
}

fn role_after(change: MemberChange) -> &'static str {
    match change {
        MemberChange::Join | MemberChange::Demote => "participant",
        MemberChange::Leave => "left",
        MemberChange::Promote => "admin",
    }
}

pub(crate) fn members_events(
    session: &SessionName,
    me: Option<&Me>,
    group: &ChatId,
    change: MemberChange,
    members: &[ChatId],
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let joined: Vec<&str> = members.iter().map(ChatId::as_str).collect();
    let participants: Vec<Value> = members
        .iter()
        .map(|member| json!({"id": member, "role": role_after(change)}))
        .collect();
    let mut events = vec![(
        "group.v2.participants",
        json!({
            "type": change_name(change),
            "timestamp": timestamp_secs,
            "group": {"id": group},
            "participants": participants,
            "_data": {},
        }),
    )];
    let own = me.map(|me| &me.id);
    if own.is_some_and(|own| members.contains(own)) {
        match change {
            MemberChange::Join => events.push((
                "group.v2.join",
                json!({"timestamp": timestamp_secs, "group": {"id": group}, "_data": {}}),
            )),
            MemberChange::Leave => events.push((
                "group.v2.leave",
                json!({"timestamp": timestamp_secs, "group": {"id": group}, "_data": {}}),
            )),
            _ => {}
        }
    }
    events
        .into_iter()
        .map(|(name, payload)| {
            let key = digest(&[
                session.as_str(),
                name,
                group.as_str(),
                change_name(change),
                &joined.join(","),
                &timestamp_secs.to_string(),
            ]);
            envelope(
                session,
                me,
                Some(group),
                name,
                &key,
                millis(timestamp_secs),
                &payload,
            )
        })
        .collect()
}

pub(crate) fn edit_events(
    session: &SessionName,
    me: Option<&Me>,
    group: &ChatId,
    edit: &GroupEdit,
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let mut info = json!({"id": group});
    let mut data = json!({});
    let label = match edit {
        GroupEdit::Subject(subject) => {
            info["subject"] = json!(subject.expose());
            "subject"
        }
        GroupEdit::Description(description) => {
            info["description"] = json!(description.expose());
            "description"
        }
        GroupEdit::Setting(GroupSetting::InfoAdminOnly, on) => {
            data["infoAdminOnly"] = json!(on);
            "info-admin-only"
        }
        GroupEdit::Setting(GroupSetting::MessagesAdminOnly, on) => {
            info["membersCanSendMessages"] = json!(!on);
            "messages-admin-only"
        }
        GroupEdit::Setting(GroupSetting::MembersCanAdd, on) => {
            info["membersCanAddNewMember"] = json!(on);
            "member-add-mode"
        }
        GroupEdit::Setting(GroupSetting::ShareHistory, on) => {
            data["membersCanShareHistory"] = json!(on);
            "member-share-history-mode"
        }
        GroupEdit::Setting(GroupSetting::ApprovalRequired, on) => {
            info["newMembersApprovalRequired"] = json!(on);
            "membership-approval"
        }
    };
    let payload = json!({"timestamp": timestamp_secs, "group": info, "_data": data});
    let key = digest(&[
        session.as_str(),
        "group.v2.update",
        group.as_str(),
        label,
        &payload.to_string(),
    ]);
    vec![envelope(
        session,
        me,
        Some(group),
        "group.v2.update",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

pub(crate) fn group_ack_events(
    session: &SessionName,
    me: Option<&Me>,
    ack: (&MessageId, &ChatId, &ChatId, AckLevel),
    now: UnixMillis,
) -> Vec<OutboxEvent> {
    let (id, chat, participant, level) = ack;
    let (number, name) = ack_number(level);
    let payload = json!({
        "id": wire_message_id(true, chat, id),
        "from": chat.as_str(),
        "to": null,
        "participant": participant.as_str(),
        "fromMe": true,
        "ack": number,
        "ackName": name,
    });
    let key = digest(&[
        session.as_str(),
        "message.ack.group",
        chat.as_str(),
        id.as_str(),
        participant.as_str(),
        name,
        &now.to_string(),
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.ack.group",
        &key,
        now,
        &payload,
    )]
}

pub(crate) fn call_events(
    session: &SessionName,
    me: Option<&Me>,
    kind: CallKind,
    call: (&str, &ChatId, bool, bool),
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let (id, from, is_video, is_group) = call;
    let name = match kind {
        CallKind::Received => "call.received",
        CallKind::Accepted => "call.accepted",
        CallKind::Rejected => "call.rejected",
    };
    let payload = json!({
        "id": id,
        "from": from.as_str(),
        "timestamp": timestamp_secs,
        "isVideo": is_video,
        "isGroup": is_group,
        "_data": {},
    });
    let key = digest(&[session.as_str(), name, from.as_str(), id]);
    vec![envelope(
        session,
        me,
        Some(from),
        name,
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

pub(crate) fn archive_events(
    session: &SessionName,
    me: Option<&Me>,
    chat: &ChatId,
    archived: bool,
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let payload = json!({"id": chat.as_str(), "archived": archived, "timestamp": timestamp_secs});
    let key = digest(&[
        session.as_str(),
        "chat.archive",
        chat.as_str(),
        if archived { "on" } else { "off" },
        &timestamp_secs.to_string(),
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "chat.archive",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

pub(crate) fn waiting_events(
    session: &SessionName,
    me: Option<&Me>,
    message: (&MessageId, &ChatId, bool),
    timestamp_secs: u64,
) -> Vec<OutboxEvent> {
    let (id, chat, from_me) = message;
    let payload = message_payload(me, from_me, chat, id, timestamp_secs, "", None);
    let key = digest(&[
        session.as_str(),
        "message.waiting",
        chat.as_str(),
        id.as_str(),
    ]);
    vec![envelope(
        session,
        me,
        Some(chat),
        "message.waiting",
        &key,
        millis(timestamp_secs),
        &payload,
    )]
}

fn label_json(label: &LabelRow) -> Value {
    json!({
        "id": label.id,
        "name": label.name.expose(),
        "color": label.color,
        "colorHex": color_hex(label.color),
        "type": 0,
        "isActive": true,
    })
}

pub(crate) fn directory_events(
    session: &SessionName,
    me: Option<&Me>,
    change: &DirectoryChange,
    now: UnixMillis,
) -> Vec<OutboxEvent> {
    let (name, payload, chat) = match change {
        DirectoryChange::LabelSaved(label) => ("label.upsert", label_json(label), None),
        DirectoryChange::LabelDeleted(label) => ("label.deleted", label_json(label), None),
        DirectoryChange::ChatLabeled { chat, label, on } => (
            if *on {
                "label.chat.added"
            } else {
                "label.chat.deleted"
            },
            json!({"labelId": label, "chatId": chat.as_str(), "label": null}),
            Some(chat),
        ),
        _ => return Vec::new(),
    };
    let key = digest(&[
        session.as_str(),
        name,
        &payload.to_string(),
        &now.to_string(),
    ]);
    vec![envelope(session, me, chat, name, &key, now, &payload)]
}

pub(crate) fn outbox(
    session: &SessionName,
    event: &ProtocolEvent,
    now: UnixMillis,
    me: Option<&Me>,
) -> Vec<OutboxEvent> {
    match event {
        ProtocolEvent::GroupMembers {
            group,
            change,
            members,
            timestamp_secs,
        } => members_events(session, me, group, *change, members, *timestamp_secs),
        ProtocolEvent::GroupEdited {
            group,
            edit,
            timestamp_secs,
        } => edit_events(session, me, group, edit, *timestamp_secs),
        ProtocolEvent::GroupAck {
            id,
            chat,
            participant,
            level,
        } => group_ack_events(session, me, (id, chat, participant, *level), now),
        ProtocolEvent::Call {
            kind,
            id,
            from,
            timestamp_secs,
            is_video,
            is_group,
        } => call_events(
            session,
            me,
            *kind,
            (id, from, *is_video, *is_group),
            *timestamp_secs,
        ),
        ProtocolEvent::ChatArchived {
            chat,
            archived,
            timestamp_secs,
        } => archive_events(session, me, chat, *archived, *timestamp_secs),
        ProtocolEvent::MessageWaiting {
            id,
            chat,
            from_me,
            timestamp_secs,
        } => waiting_events(session, me, (id, chat, *from_me), *timestamp_secs),
        ProtocolEvent::Directory(change) => directory_events(session, me, change, now),
        _ => Vec::new(),
    }
}
