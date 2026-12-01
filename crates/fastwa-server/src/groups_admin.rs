use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use fastwa_core::domain::ChatId;
use fastwa_core::groups::{GroupInfo, GroupSetting, ParticipantOp, ParticipantResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::profile::{PictureFile, decode_picture};
use crate::requests::working_session_within_wait;
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

const GROUP_SERVER: &str = "@g.us";

#[derive(Deserialize)]
pub struct Participant {
    id: ChatId,
}

#[derive(Deserialize)]
pub struct CreateIn {
    name: String,
    participants: Vec<Participant>,
}

#[derive(Deserialize)]
pub struct ParticipantsIn {
    participants: Vec<Participant>,
}

#[derive(Deserialize)]
pub struct CodeIn {
    code: String,
}

#[derive(Deserialize)]
pub struct CodeQuery {
    code: String,
}

#[derive(Deserialize)]
pub struct SubjectIn {
    subject: String,
}

#[derive(Deserialize)]
pub struct DescriptionIn {
    description: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminsOnlyIn {
    admins_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberAddIn {
    members_can_add_new_member: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalIn {
    new_members_approval_required: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/{session}/groups", post(create).get(list))
        .route("/api/v1/{session}/groups/count", get(count))
        .route("/api/v1/{session}/groups/refresh", post(refresh))
        .route("/api/v1/{session}/groups/join", post(join))
        .route("/api/v1/{session}/groups/join-info", get(join_info))
        .route("/api/v1/{session}/groups/{chat}", get(show).delete(leave))
        .route("/api/v1/{session}/groups/{chat}/leave", post(leave))
        .route(
            "/api/v1/{session}/groups/{chat}/picture",
            get(picture).put(set_picture).delete(remove_picture),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/v2/tags/my",
            put(set_tag),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/settings/security/member-share-history-mode",
            get(share_history).put(set_share_history),
        )
        .route("/api/v1/{session}/groups/{chat}/subject", put(subject))
        .route(
            "/api/v1/{session}/groups/{chat}/description",
            put(description),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/invite-code",
            get(invite_code),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/invite-code/revoke",
            post(revoke_invite_code),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants",
            get(participants),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/add",
            post(|state, path, body| change(state, path, body, ParticipantOp::Add)),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/remove",
            post(|state, path, body| change(state, path, body, ParticipantOp::Remove)),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/admin/promote",
            post(|state, path, body| change(state, path, body, ParticipantOp::Promote)),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/admin/demote",
            post(|state, path, body| change(state, path, body, ParticipantOp::Demote)),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/settings/security/info-admin-only",
            get(info_admin_only).put(set_info_admin_only),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/settings/security/messages-admin-only",
            get(messages_admin_only).put(set_messages_admin_only),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/settings/security/member-add-mode",
            get(member_add_mode).put(set_member_add_mode),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/settings/security/membership-approval",
            get(membership_approval).put(set_membership_approval),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/join-requests",
            get(join_requests),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/join-requests/approve",
            post(|state, path, body| decide(state, path, body, true)),
        )
        .route(
            "/api/v1/{session}/groups/{chat}/participants/join-requests/reject",
            post(|state, path, body| decide(state, path, body, false)),
        )
}

fn group_of(raw: &str) -> Result<ChatId, ApiError> {
    ChatId::try_from(raw)
        .ok()
        .filter(|group| group.as_str().ends_with(GROUP_SERVER))
        .ok_or_else(|| ApiError::Invalid("the group id must end with @g.us".into()))
}

fn ids_of(participants: Vec<Participant>) -> Result<Vec<ChatId>, ApiError> {
    if participants.is_empty() {
        return Err(ApiError::Invalid(
            "participants needs at least one id".into(),
        ));
    }
    Ok(participants
        .into_iter()
        .map(|participant| participant.id)
        .collect())
}

fn members_json(info: &GroupInfo) -> Value {
    json!(info.members)
}

fn info_json(info: &GroupInfo) -> Value {
    json!({
        "id": info.id,
        "subject": info.subject.expose(),
        "description": info.description.expose(),
        "membersCanAddNewMember": info.on(GroupSetting::MembersCanAdd),
        "membersCanSendMessages": !info.on(GroupSetting::MessagesAdminOnly),
        "newMembersApprovalRequired": info.on(GroupSetting::ApprovalRequired),
        "participants": members_json(info),
    })
}

fn results_json(results: &[ParticipantResult]) -> Value {
    Value::Array(
        results
            .iter()
            .map(|result| {
                json!({
                    "requesterId": result.id,
                    "success": result.error.is_none(),
                    "error": result.error,
                })
            })
            .collect(),
    )
}

fn done() -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!({"success": true})))
}

async fn create(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<CreateIn>,
) -> Reply {
    if request.name.is_empty() {
        return Err(ApiError::Invalid("name is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    let info = state
        .protocol
        .group_create(&session, &request.name, &ids_of(request.participants)?)
        .await?;
    Ok((StatusCode::CREATED, Json(info_json(&info))))
}

async fn list(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let groups: BTreeMap<String, Value> = state
        .protocol
        .group_list(&session)
        .await?
        .iter()
        .map(|info| (info.id.as_str().to_owned(), info_json(info)))
        .collect();
    Ok((StatusCode::OK, Json(json!(groups))))
}

async fn count(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let count = state.protocol.group_list(&session).await?.len();
    Ok((StatusCode::OK, Json(json!({"count": count}))))
}

async fn refresh(State(state): State<AppState>, Path(session): Path<String>) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    state.protocol.group_list(&session).await?;
    Ok(done())
}

async fn join(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<CodeIn>,
) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let group = state.protocol.group_join(&session, &request.code).await?;
    Ok((StatusCode::OK, Json(json!({"id": group}))))
}

async fn join_info(
    State(state): State<AppState>,
    Path(session): Path<String>,
    Query(query): Query<CodeQuery>,
) -> Reply {
    let session = working_session_within_wait(&state, &session).await?;
    let info = state
        .protocol
        .group_join_info(&session, &query.code)
        .await?;
    Ok((StatusCode::OK, Json(info_json(&info))))
}

async fn show(State(state): State<AppState>, Path((session, id)): Path<(String, String)>) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let info = state.protocol.group_get(&session, &group).await?;
    Ok((StatusCode::OK, Json(info_json(&info))))
}

async fn leave(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state.protocol.group_leave(&session, &group).await?;
    Ok(done())
}

async fn subject(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<SubjectIn>,
) -> Reply {
    let group = group_of(&id)?;
    if request.subject.is_empty() {
        return Err(ApiError::Invalid("subject is required".into()));
    }
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .group_set_subject(&session, &group, &request.subject)
        .await?;
    Ok(done())
}

async fn description(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<DescriptionIn>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .group_set_description(&session, &group, &request.description)
        .await?;
    Ok(done())
}

async fn invite(state: AppState, session: String, id: String, reset: bool) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let code = state
        .protocol
        .group_invite_code(&session, &group, reset)
        .await?;
    Ok((StatusCode::OK, Json(json!(code.expose()))))
}

async fn invite_code(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    invite(state, session, id, false).await
}

async fn revoke_invite_code(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    invite(state, session, id, true).await
}

async fn participants(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let info = state.protocol.group_get(&session, &group).await?;
    Ok((StatusCode::OK, Json(members_json(&info))))
}

async fn change(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<ParticipantsIn>,
    op: ParticipantOp,
) -> Reply {
    let group = group_of(&id)?;
    let ids = ids_of(request.participants)?;
    let session = working_session_within_wait(&state, &session).await?;
    let results = state
        .protocol
        .group_change_members(&session, &group, op, &ids)
        .await?;
    Ok((StatusCode::OK, Json(results_json(&results))))
}

async fn setting_value(
    state: &AppState,
    session: &str,
    id: &str,
    read: fn(&GroupInfo) -> bool,
) -> Result<bool, ApiError> {
    let group = group_of(id)?;
    let session = working_session_within_wait(state, session).await?;
    Ok(read(&state.protocol.group_get(&session, &group).await?))
}

async fn set_setting(
    state: &AppState,
    session: &str,
    id: &str,
    setting: GroupSetting,
    value: bool,
) -> Reply {
    let group = group_of(id)?;
    let session = working_session_within_wait(state, session).await?;
    state
        .protocol
        .group_set(&session, &group, setting, value)
        .await?;
    Ok((StatusCode::OK, Json(json!(value))))
}

async fn info_admin_only(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let value = setting_value(&state, &session, &id, |info| {
        info.on(GroupSetting::InfoAdminOnly)
    })
    .await?;
    Ok((StatusCode::OK, Json(json!({"adminsOnly": value}))))
}

async fn set_info_admin_only(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<AdminsOnlyIn>,
) -> Reply {
    set_setting(
        &state,
        &session,
        &id,
        GroupSetting::InfoAdminOnly,
        request.admins_only,
    )
    .await
}

async fn messages_admin_only(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let value = setting_value(&state, &session, &id, |info| {
        info.on(GroupSetting::MessagesAdminOnly)
    })
    .await?;
    Ok((StatusCode::OK, Json(json!({"adminsOnly": value}))))
}

async fn set_messages_admin_only(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<AdminsOnlyIn>,
) -> Reply {
    set_setting(
        &state,
        &session,
        &id,
        GroupSetting::MessagesAdminOnly,
        request.admins_only,
    )
    .await
}

async fn member_add_mode(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let value = setting_value(&state, &session, &id, |info| {
        info.on(GroupSetting::MembersCanAdd)
    })
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({"membersCanAddNewMember": value})),
    ))
}

async fn set_member_add_mode(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<MemberAddIn>,
) -> Reply {
    set_setting(
        &state,
        &session,
        &id,
        GroupSetting::MembersCanAdd,
        request.members_can_add_new_member,
    )
    .await
}

async fn membership_approval(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let value = setting_value(&state, &session, &id, |info| {
        info.on(GroupSetting::ApprovalRequired)
    })
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({"newMembersApprovalRequired": value})),
    ))
}

async fn set_membership_approval(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<ApprovalIn>,
) -> Reply {
    set_setting(
        &state,
        &session,
        &id,
        GroupSetting::ApprovalRequired,
        request.new_members_approval_required,
    )
    .await
}

async fn join_requests(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let requests: Vec<Value> = state
        .protocol
        .group_join_requests(&session, &group)
        .await?
        .into_iter()
        .map(|requester| json!({"requesterId": requester, "requesterPn": null}))
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(requests))))
}

async fn decide(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<ParticipantsIn>,
    approve: bool,
) -> Reply {
    let group = group_of(&id)?;
    let ids = ids_of(request.participants)?;
    let session = working_session_within_wait(&state, &session).await?;
    let results = state
        .protocol
        .group_decide_requests(&session, &group, approve, &ids)
        .await?;
    Ok((StatusCode::OK, Json(results_json(&results))))
}

#[derive(Deserialize)]
pub struct TagIn {
    tag: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareHistoryIn {
    members_can_share_history: bool,
}

#[derive(Deserialize)]
pub struct PictureBody {
    file: PictureFile,
}

async fn picture(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    let url = state.protocol.profile_picture_url(&session, &group).await?;
    Ok((StatusCode::OK, Json(json!({"url": url}))))
}

async fn set_picture(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<PictureBody>,
) -> Reply {
    let group = group_of(&id)?;
    let bytes = decode_picture(request.file)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .group_picture_set(&session, &group, Some(&bytes))
        .await?;
    Ok(done())
}

async fn remove_picture(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .group_picture_set(&session, &group, None)
        .await?;
    Ok(done())
}

async fn set_tag(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<TagIn>,
) -> Reply {
    let group = group_of(&id)?;
    let session = working_session_within_wait(&state, &session).await?;
    state
        .protocol
        .group_tag(&session, &group, &request.tag)
        .await?;
    Ok((StatusCode::OK, Json(json!(true))))
}

async fn share_history(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
) -> Reply {
    let value = setting_value(&state, &session, &id, |info| {
        info.on(GroupSetting::ShareHistory)
    })
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({"membersCanShareHistory": value})),
    ))
}

async fn set_share_history(
    State(state): State<AppState>,
    Path((session, id)): Path<(String, String)>,
    ApiJson(request): ApiJson<ShareHistoryIn>,
) -> Reply {
    set_setting(
        &state,
        &session,
        &id,
        GroupSetting::ShareHistory,
        request.members_can_share_history,
    )
    .await
}
