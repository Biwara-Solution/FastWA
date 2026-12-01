use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{post, put};
use axum::{Extension, Json, Router};
use fastwa_core::domain::{ChatId, MessageId, MessageRef};
use fastwa_core::messages::Sent;
use fastwa_core::port::{Content, Outbound, Quote, Redacted, VcardContact};
use fastwa_store::ApiKeyInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::json::ApiJson;
use crate::requests::{idempotency_key, sent_view, working_session, working_session_within_wait};
use crate::state::AppState;

type Reply = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationIn {
    session: String,
    chat_id: ChatId,
    latitude: f64,
    longitude: f64,
    title: Option<String>,
    #[serde(rename = "reply_to")]
    reply_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactIn {
    vcard: Option<String>,
    full_name: Option<String>,
    organization: Option<String>,
    phone_number: Option<String>,
    whatsapp_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcardIn {
    session: String,
    chat_id: ChatId,
    contacts: Vec<ContactIn>,
    #[serde(rename = "reply_to")]
    reply_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollBody {
    name: String,
    options: Vec<String>,
    multiple_answers: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollIn {
    session: String,
    chat_id: ChatId,
    poll: PollBody,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewBody {
    url: String,
    title: String,
    description: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewIn {
    session: String,
    chat_id: ChatId,
    text: String,
    preview: PreviewBody,
    #[serde(rename = "reply_to")]
    reply_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionIn {
    session: String,
    message_id: String,
    reaction: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarIn {
    session: String,
    message_id: String,
    star: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/sendLocation", post(send_location))
        .route("/api/v1/sendContactVcard", post(send_vcard))
        .route("/api/v1/sendPoll", post(send_poll))
        .route("/api/v1/send/link-custom-preview", post(send_preview))
        .route("/api/v1/reaction", put(react))
        .route("/api/v1/star", put(star))
}

fn target_of(raw: &str) -> Result<MessageRef, ApiError> {
    MessageRef::parse(raw).map_err(|error| ApiError::Invalid(error.to_string()))
}

pub fn quote_of(
    chat: &ChatId,
    reply_to: Option<&str>,
    mentions: Vec<ChatId>,
) -> Result<Quote, ApiError> {
    let reply_to = match reply_to {
        None => None,
        Some(raw) => Some(MessageRef::parse(raw).or_else(|_| {
            MessageId::try_from(raw)
                .map(|id| MessageRef {
                    from_me: false,
                    chat: chat.clone(),
                    id,
                    participant: None,
                })
                .map_err(|error| ApiError::Invalid(error.to_string()))
        })?),
    };
    Ok(Quote { reply_to, mentions })
}

fn vcard_name(vcard: &str) -> Option<&str> {
    vcard
        .lines()
        .find_map(|line| line.trim_end_matches('\r').strip_prefix("FN:"))
}

fn contact_of(contact: ContactIn) -> Result<VcardContact, ApiError> {
    let missing = || ApiError::Invalid("a contact needs vcard, or fullName and phoneNumber".into());
    if let Some(vcard) = contact.vcard {
        let name = vcard_name(&vcard).unwrap_or_default().to_owned();
        return Ok(VcardContact {
            display_name: Redacted::new(name),
            vcard: Redacted::new(vcard),
        });
    }
    let (Some(name), Some(phone)) = (contact.full_name, contact.phone_number) else {
        return Err(missing());
    };
    let waid = contact
        .whatsapp_id
        .unwrap_or_else(|| phone.chars().filter(char::is_ascii_digit).collect());
    let organization = contact.organization.unwrap_or_default();
    let vcard = format!(
        "BEGIN:VCARD\nVERSION:3.0\nFN:{name}\nORG:{organization};\nTEL;type=CELL;type=VOICE;waid={waid}:{phone}\nEND:VCARD"
    );
    Ok(VcardContact {
        display_name: Redacted::new(name),
        vcard: Redacted::new(vcard),
    })
}

async fn send(
    state: &AppState,
    caller: &ApiKeyInfo,
    headers: &HeaderMap,
    session: &str,
    chat: &ChatId,
    message: Outbound,
) -> Reply {
    let session = working_session(state, session).await?;
    state
        .auth
        .take_send_token(&caller.id, session.as_str())
        .map_err(ApiError::RateLimited)?;
    let key = idempotency_key(headers)?;
    let sent = state
        .messages
        .send_outbound(&session, chat, &message, &caller.id, key.as_deref())
        .await?;
    Ok((StatusCode::CREATED, Json(sent_view(chat, &sent, false))))
}

async fn send_location(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<LocationIn>,
) -> Reply {
    if !(-90.0..=90.0).contains(&request.latitude) || !(-180.0..=180.0).contains(&request.longitude)
    {
        return Err(ApiError::Invalid(
            "latitude must be -90 to 90 and longitude -180 to 180".into(),
        ));
    }
    let message = Outbound {
        content: Content::Location {
            latitude: request.latitude,
            longitude: request.longitude,
            title: request.title.map(Redacted::new),
        },
        quote: quote_of(&request.chat_id, request.reply_to.as_deref(), Vec::new())?,
    };
    send(
        &state,
        &caller,
        &headers,
        &request.session,
        &request.chat_id,
        message,
    )
    .await
}

async fn send_vcard(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<VcardIn>,
) -> Reply {
    if request.contacts.is_empty() {
        return Err(ApiError::Invalid(
            "contacts needs at least one contact".into(),
        ));
    }
    let contacts = request
        .contacts
        .into_iter()
        .map(contact_of)
        .collect::<Result<Vec<_>, _>>()?;
    let message = Outbound {
        content: Content::Contacts(contacts),
        quote: quote_of(&request.chat_id, request.reply_to.as_deref(), Vec::new())?,
    };
    send(
        &state,
        &caller,
        &headers,
        &request.session,
        &request.chat_id,
        message,
    )
    .await
}

const POLL_OPTIONS_MIN: usize = 2;
const POLL_OPTIONS_MAX: usize = 12;

async fn send_poll(State(state): State<AppState>, ApiJson(request): ApiJson<PollIn>) -> Reply {
    let PollBody {
        name,
        options,
        multiple_answers,
    } = request.poll;
    if name.is_empty() || !(POLL_OPTIONS_MIN..=POLL_OPTIONS_MAX).contains(&options.len()) {
        return Err(ApiError::Invalid(
            "a poll needs a name and 2 to 12 options".into(),
        ));
    }
    let selectable = if multiple_answers {
        u32::try_from(options.len()).unwrap_or(1)
    } else {
        1
    };
    let session = working_session(&state, &request.session).await?;
    let id = state
        .protocol
        .send_poll(&session, &request.chat_id, &name, &options, selectable)
        .await?;
    let sent = Sent {
        id: MessageId::try_from(format!("true_{}_{id}", request.chat_id))
            .map_err(|_| ApiError::Internal)?,
        at_millis: state.clock.now_millis(),
    };
    Ok((
        StatusCode::CREATED,
        Json(sent_view(&request.chat_id, &sent, false)),
    ))
}

async fn send_preview(
    State(state): State<AppState>,
    Extension(caller): Extension<ApiKeyInfo>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<PreviewIn>,
) -> Reply {
    if request.text.is_empty() {
        return Err(ApiError::Invalid("text is required".into()));
    }
    let message = Outbound {
        content: Content::LinkPreview {
            text: Redacted::new(request.text),
            url: request.preview.url,
            title: Redacted::new(request.preview.title),
            description: Redacted::new(request.preview.description),
        },
        quote: quote_of(&request.chat_id, request.reply_to.as_deref(), Vec::new())?,
    };
    send(
        &state,
        &caller,
        &headers,
        &request.session,
        &request.chat_id,
        message,
    )
    .await
}

async fn react(State(state): State<AppState>, ApiJson(request): ApiJson<ReactionIn>) -> Reply {
    let target = target_of(&request.message_id)?;
    let session = working_session_within_wait(&state, &request.session).await?;
    state
        .protocol
        .react(&session, &target, &request.reaction)
        .await?;
    Ok((StatusCode::OK, Json(json!({}))))
}

async fn star(State(state): State<AppState>, ApiJson(request): ApiJson<StarIn>) -> Reply {
    let target = target_of(&request.message_id)?;
    let session = working_session_within_wait(&state, &request.session).await?;
    state.protocol.star(&session, &target, request.star).await?;
    Ok((StatusCode::OK, Json(json!({}))))
}
