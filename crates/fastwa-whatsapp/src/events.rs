use fastwa_core::directory::{DirectoryChange, LabelRow};
use fastwa_core::domain::{ChatId, MessageId};
use fastwa_core::groups::GroupSetting;
use fastwa_core::media::MediaKind;
use fastwa_core::port::{
    AckLevel, CallKind, FailureReason, GroupEdit, Me, MediaRef, MemberChange, PresenceState,
    ProtocolEvent, Redacted,
};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::{Event, InboundMessage, wa};
use whatsapp_rust::proto_helpers::MessageExt;
use whatsapp_rust::types::events::{
    ArchiveUpdate, ContactUpdate, DeleteChatUpdate, GroupUpdate, LabelAssociationUpdate,
    LabelEditUpdate, MarkChatAsReadUpdate, PinUpdate, PushNameUpdate, UndecryptableMessage,
};
use whatsapp_rust::types::events::{ConnectFailure, ConnectFailureReason};
use whatsapp_rust::types::presence::{ChatPresence, ChatPresenceMedia, ReceiptType};
use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
use whatsapp_rust::wacore::types::call::{
    CallAction, CallEndedElsewhere, ElsewhereOutcome, IncomingCall,
};

use crate::chat::chat_id;

#[must_use]
pub fn ends_connection(event: &ProtocolEvent) -> bool {
    matches!(
        event,
        ProtocolEvent::Disconnected { .. } | ProtocolEvent::LoggedOut { .. }
    )
}

fn direct_chat(jid: &Jid) -> Option<ChatId> {
    chat_id(jid).filter(ChatId::is_direct)
}

#[must_use]
pub fn identity(pn: Option<&Jid>, push_name: &str) -> Option<Me> {
    Some(Me {
        id: chat_id(pn?)?,
        push_name: Redacted::new(push_name.to_owned()),
    })
}

fn disconnected(reason: FailureReason) -> Vec<ProtocolEvent> {
    vec![ProtocolEvent::Disconnected { reason }]
}

fn logged_out(reason: FailureReason) -> Vec<ProtocolEvent> {
    vec![ProtocolEvent::LoggedOut { reason }]
}

fn connect_failure(failure: &ConnectFailure) -> Vec<ProtocolEvent> {
    match failure.reason {
        ConnectFailureReason::TempBanned => logged_out(FailureReason::Banned),
        ConnectFailureReason::AccountLocked => logged_out(FailureReason::AccountLocked),
        reason if reason.is_logged_out() => logged_out(FailureReason::LoggedOut),
        ConnectFailureReason::ClientOutdated => disconnected(FailureReason::ClientOutdated),
        _ => disconnected(FailureReason::ConnectRefused),
    }
}

macro_rules! reference {
    ($message:expr, $kind:expr, $file_name:expr) => {{
        let message = $message;
        Some(MediaRef {
            kind: $kind,
            mimetype: message.mimetype.clone().unwrap_or_default(),
            file_name: $file_name,
            length: message.file_length.unwrap_or_default(),
            direct_path: message.direct_path.clone()?,
            key: message.media_key.clone()?,
            file_sha256: message.file_sha256.clone()?,
            file_enc_sha256: message.file_enc_sha256.clone()?,
            url: None,
        })
    }};
}

fn media_ref(base: &wa::Message) -> Option<MediaRef> {
    if let Some(image) = base.image_message.as_option() {
        return reference!(image, MediaKind::Image, None);
    }
    if let Some(video) = base.video_message.as_option() {
        return reference!(video, MediaKind::Video, None);
    }
    if let Some(audio) = base.audio_message.as_option() {
        return reference!(audio, MediaKind::Voice, None);
    }
    if let Some(document) = base.document_message.as_option() {
        return reference!(document, MediaKind::File, document.file_name.clone());
    }
    None
}

fn group_message_event(inbound: &InboundMessage, chat: ChatId) -> Option<ProtocolEvent> {
    let info = &inbound.info;
    let text = inbound.message.get_base_message().text_content()?;
    Some(ProtocolEvent::GroupMessage {
        id: MessageId::try_from(info.id.clone()).ok()?,
        chat,
        participant: chat_id(&info.source.sender)?,
        from_me: info.source.is_from_me,
        timestamp_secs: u64::try_from(info.timestamp.timestamp()).unwrap_or_default(),
        text: Redacted::new(text.to_owned()),
        push_name: Redacted::new(info.push_name.clone()),
    })
}

pub(crate) fn message_event(inbound: &InboundMessage) -> Option<ProtocolEvent> {
    let info = &inbound.info;
    let source_chat = chat_id(&info.source.chat)?;
    if source_chat.is_group() {
        return group_message_event(inbound, source_chat);
    }
    let chat = source_chat.is_direct().then_some(source_chat)?;
    let from_me = info.source.is_from_me;
    let timestamp_secs = u64::try_from(info.timestamp.timestamp()).unwrap_or_default();
    let base = inbound.message.get_base_message();
    let target = |key: &wa::MessageKey| key.id.clone().and_then(|id| MessageId::try_from(id).ok());
    if let Some(protocol) = base.protocol_message.as_option() {
        let id = protocol.key.as_option().and_then(target)?;
        return match protocol.r#type {
            Some(wa::message::protocol_message::Type::Revoke) => Some(ProtocolEvent::Revoked {
                id,
                chat,
                from_me,
                timestamp_secs,
            }),
            Some(wa::message::protocol_message::Type::MessageEdit) => {
                let edited = protocol.edited_message.as_option()?;
                let text = edited.text_content()?.to_owned();
                Some(ProtocolEvent::Edited {
                    id,
                    chat,
                    from_me,
                    timestamp_secs,
                    text: Redacted::new(text),
                })
            }
            _ => None,
        };
    }
    if let Some(reaction) = base.reaction_message.as_option() {
        let id = reaction.key.as_option().and_then(target)?;
        return Some(ProtocolEvent::Reaction {
            id,
            chat,
            from_me,
            target_from_me: reaction
                .key
                .as_option()
                .and_then(|key| key.from_me)
                .unwrap_or(false),
            timestamp_secs,
            emoji: reaction.text.clone().unwrap_or_default(),
        });
    }
    Some(ProtocolEvent::Message {
        id: MessageId::try_from(info.id.clone()).ok()?,
        chat,
        from_me,
        timestamp_secs,
        text: base
            .text_content()
            .or_else(|| base.get_caption())
            .map(|text| Redacted::new(text.to_owned())),
        media: media_ref(base),
    })
}

fn ack_level(kind: &ReceiptType) -> Option<AckLevel> {
    match kind {
        ReceiptType::Sent | ReceiptType::Sender => Some(AckLevel::Server),
        ReceiptType::Delivered => Some(AckLevel::Device),
        ReceiptType::Read | ReceiptType::ReadSelf => Some(AckLevel::Read),
        ReceiptType::Played | ReceiptType::PlayedSelf => Some(AckLevel::Played),
        _ => None,
    }
}

fn presence(chat: &Jid, state: PresenceState) -> Vec<ProtocolEvent> {
    direct_chat(chat)
        .map(|chat| ProtocolEvent::Presence { chat, state })
        .into_iter()
        .collect()
}

fn receipt_events(receipt: &whatsapp_rust::types::events::Receipt) -> Vec<ProtocolEvent> {
    let (Some(chat), Some(level)) = (chat_id(&receipt.source.chat), ack_level(&receipt.r#type))
    else {
        return Vec::new();
    };
    let ids = receipt
        .message_ids
        .iter()
        .filter_map(|id| MessageId::try_from(id.as_str()).ok());
    if chat.is_direct() {
        return ids
            .map(|id| ProtocolEvent::Ack {
                id,
                chat: chat.clone(),
                level,
            })
            .collect();
    }
    let Some(participant) = chat_id(&receipt.source.sender).filter(|_| chat.is_group()) else {
        return Vec::new();
    };
    ids.map(|id| ProtocolEvent::GroupAck {
        id,
        chat: chat.clone(),
        participant: participant.clone(),
        level,
    })
    .collect()
}

fn members_of(participants: &[GroupParticipantInfo]) -> Vec<ChatId> {
    participants
        .iter()
        .filter_map(|participant| chat_id(&participant.jid))
        .collect()
}

fn directory(change: Option<DirectoryChange>) -> Vec<ProtocolEvent> {
    change.map(ProtocolEvent::Directory).into_iter().collect()
}

fn pinned(update: &PinUpdate) -> Vec<ProtocolEvent> {
    directory(
        chat_id(&update.jid)
            .map(|chat| DirectoryChange::ChatPinned(chat, update.action.pinned.unwrap_or(false))),
    )
}

fn read_marked(update: &MarkChatAsReadUpdate) -> Vec<ProtocolEvent> {
    directory(
        chat_id(&update.jid)
            .map(|chat| DirectoryChange::ChatRead(chat, update.action.read.unwrap_or(true))),
    )
}

fn chat_deleted(update: &DeleteChatUpdate) -> Vec<ProtocolEvent> {
    directory(chat_id(&update.jid).map(DirectoryChange::ChatDeleted))
}

fn contact_named(update: &ContactUpdate) -> Vec<ProtocolEvent> {
    let name = update
        .action
        .full_name
        .clone()
        .or_else(|| update.action.first_name.clone())
        .filter(|name| !name.is_empty());
    let pn = update
        .action
        .pn_jid
        .as_deref()
        .and_then(|raw| raw.parse::<Jid>().ok())
        .and_then(|jid| chat_id(&jid));
    directory(
        chat_id(&update.jid)
            .zip(name)
            .map(|(id, name)| DirectoryChange::ContactNamed {
                id,
                name: Redacted::new(name),
                pn,
            }),
    )
}

fn push_named(update: &PushNameUpdate) -> Vec<ProtocolEvent> {
    directory(chat_id(&update.jid).map(|id| DirectoryChange::PushName {
        id,
        name: Redacted::new(update.new_push_name.clone()),
    }))
}

fn label_edited(update: &LabelEditUpdate) -> Vec<ProtocolEvent> {
    let label = LabelRow {
        id: update.label_id.clone(),
        name: Redacted::new(update.action.name.clone().unwrap_or_default()),
        color: update.action.color.unwrap_or_default(),
    };
    directory(Some(if update.action.deleted.unwrap_or(false) {
        DirectoryChange::LabelDeleted(label)
    } else {
        DirectoryChange::LabelSaved(label)
    }))
}

fn label_associated(update: &LabelAssociationUpdate) -> Vec<ProtocolEvent> {
    directory(
        chat_id(&update.chat_jid).map(|chat| DirectoryChange::ChatLabeled {
            chat,
            label: update.label_id.clone(),
            on: update.action.labeled.unwrap_or(false),
        }),
    )
}

fn group_events(update: &GroupUpdate) -> Vec<ProtocolEvent> {
    let Some(group) = chat_id(&update.group_jid) else {
        return Vec::new();
    };
    let timestamp_secs = u64::try_from(update.timestamp.timestamp()).unwrap_or_default();
    let members = |change, participants: &[GroupParticipantInfo]| ProtocolEvent::GroupMembers {
        group: group.clone(),
        change,
        members: members_of(participants),
        timestamp_secs,
    };
    let edited = |edit| ProtocolEvent::GroupEdited {
        group: group.clone(),
        edit,
        timestamp_secs,
    };
    let setting = |setting, on| edited(GroupEdit::Setting(setting, on));
    let event = match &update.action {
        GroupNotificationAction::Add { participants, .. } => {
            members(MemberChange::Join, participants)
        }
        GroupNotificationAction::Remove { participants, .. } => {
            members(MemberChange::Leave, participants)
        }
        GroupNotificationAction::Promote { participants } => {
            members(MemberChange::Promote, participants)
        }
        GroupNotificationAction::Demote { participants } => {
            members(MemberChange::Demote, participants)
        }
        GroupNotificationAction::Subject { subject, .. } => {
            edited(GroupEdit::Subject(Redacted::new(subject.clone())))
        }
        GroupNotificationAction::Description { description, .. } => edited(GroupEdit::Description(
            Redacted::new(description.clone().unwrap_or_default()),
        )),
        GroupNotificationAction::Locked { .. } => setting(GroupSetting::InfoAdminOnly, true),
        GroupNotificationAction::Unlocked => setting(GroupSetting::InfoAdminOnly, false),
        GroupNotificationAction::Announce => setting(GroupSetting::MessagesAdminOnly, true),
        GroupNotificationAction::NotAnnounce => setting(GroupSetting::MessagesAdminOnly, false),
        GroupNotificationAction::MembershipApprovalMode { enabled } => {
            setting(GroupSetting::ApprovalRequired, *enabled)
        }
        GroupNotificationAction::MemberAddMode { mode } => {
            setting(GroupSetting::MembersCanAdd, mode == "all_member_add")
        }
        _ => return Vec::new(),
    };
    vec![event]
}

fn call_event(
    kind: CallKind,
    id: &str,
    from: &Jid,
    timestamp_secs: i64,
    shape: (bool, bool),
) -> Vec<ProtocolEvent> {
    chat_id(from)
        .map(|from| ProtocolEvent::Call {
            kind,
            id: id.to_owned(),
            from,
            timestamp_secs: u64::try_from(timestamp_secs).unwrap_or_default(),
            is_video: shape.0,
            is_group: shape.1,
        })
        .into_iter()
        .collect()
}

fn incoming_call(call: &IncomingCall) -> Vec<ProtocolEvent> {
    let shape = match &call.action {
        CallAction::Offer {
            is_video,
            group_jid,
            ..
        } => (*is_video, group_jid.is_some()),
        CallAction::OfferNotice {
            is_video, is_group, ..
        } => (*is_video, *is_group),
        _ => return Vec::new(),
    };
    call_event(
        CallKind::Received,
        call.action.call_id(),
        &call.from,
        call.timestamp.timestamp(),
        shape,
    )
}

fn call_ended(ended: &CallEndedElsewhere) -> Vec<ProtocolEvent> {
    let kind = match ended.outcome {
        ElsewhereOutcome::Accepted => CallKind::Accepted,
        ElsewhereOutcome::Rejected => CallKind::Rejected,
        _ => return Vec::new(),
    };
    call_event(
        kind,
        &ended.call_id,
        &ended.from,
        ended.timestamp.timestamp(),
        (false, false),
    )
}

fn archive_event(update: &ArchiveUpdate) -> Vec<ProtocolEvent> {
    chat_id(&update.jid)
        .map(|chat| ProtocolEvent::ChatArchived {
            chat,
            archived: update.action.archived.unwrap_or(false),
            timestamp_secs: u64::try_from(update.timestamp.timestamp()).unwrap_or_default(),
        })
        .into_iter()
        .collect()
}

fn waiting_event(undecryptable: &UndecryptableMessage) -> Vec<ProtocolEvent> {
    let info = &undecryptable.info;
    let (Some(chat), Ok(id)) = (
        chat_id(&info.source.chat),
        MessageId::try_from(info.id.clone()),
    ) else {
        return Vec::new();
    };
    vec![ProtocolEvent::MessageWaiting {
        id,
        chat,
        from_me: info.source.is_from_me,
        timestamp_secs: u64::try_from(info.timestamp.timestamp()).unwrap_or_default(),
    }]
}

fn server_ack_events(ack: &whatsapp_rust::types::events::ServerAck) -> Vec<ProtocolEvent> {
    let (Some(from), None, Some("message")) = (&ack.from, &ack.error, ack.class.as_deref()) else {
        return Vec::new();
    };
    match (direct_chat(from), MessageId::try_from(ack.id.as_str())) {
        (Some(chat), Ok(id)) => vec![ProtocolEvent::Ack {
            id,
            chat,
            level: AckLevel::Server,
        }],
        _ => Vec::new(),
    }
}

#[must_use]
pub fn map_event(event: &Event) -> Vec<ProtocolEvent> {
    match event {
        Event::Connected(_) => vec![ProtocolEvent::Connected(None)],
        Event::Disconnected(_) => disconnected(FailureReason::ConnectionLost),
        Event::LoggedOut(_) => logged_out(FailureReason::LoggedOut),
        Event::TemporaryBan(_) => logged_out(FailureReason::Banned),
        Event::ConnectFailure(failure) => connect_failure(failure),
        Event::StreamReplaced(_) => disconnected(FailureReason::StreamReplaced),
        Event::ClientOutdated(_) => disconnected(FailureReason::ClientOutdated),
        Event::PairError(_) => disconnected(FailureReason::PairFailed),
        Event::PairingQrCodesExhausted(_) => disconnected(FailureReason::QrExpired),
        Event::PairingQrCode(qr) => vec![ProtocolEvent::Qr(Redacted::new(qr.code.clone()))],
        Event::PairingCode(pair) => {
            vec![ProtocolEvent::PairCode(Redacted::new(pair.code.clone()))]
        }
        Event::Messages(batch) => batch.iter().filter_map(message_event).collect(),
        Event::Receipt(receipt) => receipt_events(receipt),
        Event::GroupUpdate(update) => group_events(update),
        Event::PinUpdate(update) => pinned(update),
        Event::MarkChatAsReadUpdate(update) => read_marked(update),
        Event::DeleteChatUpdate(update) => chat_deleted(update),
        Event::ContactUpdate(update) => contact_named(update),
        Event::PushNameUpdate(update) => push_named(update),
        Event::LabelEditUpdate(update) => label_edited(update),
        Event::LabelAssociationUpdate(update) => label_associated(update),
        Event::IncomingCall(call) => incoming_call(call),
        Event::CallEndedElsewhere(ended) => call_ended(ended),
        Event::ArchiveUpdate(update) => archive_event(update),
        Event::UndecryptableMessage(undecryptable) => waiting_event(undecryptable),
        Event::ServerAck(ack) => server_ack_events(ack),
        Event::Presence(update) => presence(
            &update.from,
            if update.unavailable {
                PresenceState::Offline
            } else {
                PresenceState::Online
            },
        ),
        Event::ChatPresence(update) => presence(
            &update.source.chat,
            match (update.state, update.media) {
                (ChatPresence::Paused, _) => PresenceState::Paused,
                (ChatPresence::Composing, ChatPresenceMedia::Audio) => PresenceState::Recording,
                (ChatPresence::Composing, _) => PresenceState::Typing,
            },
        ),
        _ => Vec::new(),
    }
}
