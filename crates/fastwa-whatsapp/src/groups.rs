use fastwa_core::channels::ChannelInfo;
use fastwa_core::domain::ChatId;
use fastwa_core::groups::{GroupInfo, GroupSetting, ParticipantResult};
use fastwa_core::port::Redacted;
use whatsapp_rust::{
    GroupMetadata, Jid, MemberAddMode, MemberShareHistoryMode, NewsletterMetadata,
    NewsletterVerification, ParticipantChangeResponse,
};

use crate::chat::{chat_id, jid};

pub fn info_of(metadata: &GroupMetadata) -> Option<GroupInfo> {
    Some(GroupInfo {
        id: chat_id(&metadata.id)?,
        subject: Redacted::new(metadata.subject.clone()),
        description: Redacted::new(metadata.description.clone().unwrap_or_default()),
        members: metadata
            .participants
            .iter()
            .filter_map(crate::protocol::member)
            .collect(),
        enabled: [
            (metadata.is_locked, GroupSetting::InfoAdminOnly),
            (metadata.is_announcement, GroupSetting::MessagesAdminOnly),
            (
                metadata.member_add_mode == Some(MemberAddMode::AllMemberAdd),
                GroupSetting::MembersCanAdd,
            ),
            (metadata.membership_approval, GroupSetting::ApprovalRequired),
            (
                metadata.member_share_history_mode == Some(MemberShareHistoryMode::AllMemberShare),
                GroupSetting::ShareHistory,
            ),
        ]
        .into_iter()
        .filter_map(|(on, setting)| on.then_some(setting))
        .collect(),
    })
}

pub fn channel_of(channel: &NewsletterMetadata) -> Option<ChannelInfo> {
    Some(ChannelInfo {
        id: chat_id(&channel.jid)?,
        name: Redacted::new(channel.name.clone()),
        description: Redacted::new(channel.description.clone().unwrap_or_default()),
        subscribers: channel.subscriber_count,
        verified: channel.verification == NewsletterVerification::Verified,
        role: channel
            .role
            .as_ref()
            .map(|role| format!("{role:?}").to_uppercase()),
        invite: channel.invite_code.clone(),
        picture: channel.picture_url.clone(),
        preview: channel.preview_url.clone(),
    })
}

pub fn results_of(changes: Vec<ParticipantChangeResponse>) -> Vec<ParticipantResult> {
    changes
        .into_iter()
        .filter_map(|change| {
            Some(ParticipantResult {
                id: chat_id(&change.jid)?,
                error: change.error,
            })
        })
        .collect()
}

pub fn ids_of(chats: &[ChatId]) -> Vec<Jid> {
    chats.iter().map(jid).collect()
}
