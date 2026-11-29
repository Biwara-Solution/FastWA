use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::time::Duration;

use crate::domain::{ChatId, DomainError, MessageId, SessionName};
use crate::port::{
    Clock, Idempotency, MessageStore, OutboundMedia, Protocol, ProtocolError, ProtocolEvent,
    RecentMessage, Redacted, Reservation, SendKey, SendRecord, SendState, StoreError, UnixMillis,
};

pub const KEY_TTL_MILLIS: UnixMillis = 7 * 24 * 60 * 60 * 1000;
pub const NOT_SENT_CODE: u16 = 0;
const SEEN_LOOKBACK: usize = 100;
const SETTLE_ATTEMPTS: u32 = 4;
const SETTLE_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub enum MessageError {
    #[error("a send with this key is still in progress")]
    Pending,
    #[error("the outcome of the send with this key is unknown")]
    Unknown,
    #[error("message id is not valid: {0}")]
    Id(#[from] DomainError),
    #[error("store failed: {0}")]
    Store(#[from] StoreError),
    #[error("protocol failed: {0}")]
    Protocol(#[from] ProtocolError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub id: MessageId,
    pub at_millis: UnixMillis,
}

fn new_bare_id() -> String {
    let high = RandomState::new().build_hasher().finish();
    let low = RandomState::new().build_hasher().finish();
    let digits = format!("{high:016X}{low:016X}");
    format!("3EB0{}", &digits[..18])
}

#[must_use]
pub fn bare_id(id: &MessageId) -> MessageId {
    let tail = id.as_str().rsplit('_').next().unwrap_or_default();
    MessageId::try_from(tail).unwrap_or_else(|_| id.clone())
}

fn outcome_state(outcome: &Result<(), ProtocolError>) -> SendState {
    match outcome {
        Ok(()) => SendState::Sent,
        Err(ProtocolError::Refused { code }) => SendState::Failed { code: *code },
        Err(ProtocolError::NotConnected | ProtocolError::NotSent(_)) => SendState::Failed {
            code: NOT_SENT_CODE,
        },
        Err(ProtocolError::Failed(_)) => SendState::Unknown,
    }
}

fn replay(record: SendRecord) -> Result<Sent, MessageError> {
    match record.state {
        SendState::Sent => Ok(Sent {
            id: record.message_id,
            at_millis: record.created_at,
        }),
        SendState::Pending => Err(MessageError::Pending),
        SendState::Unknown => Err(MessageError::Unknown),
        SendState::Failed {
            code: NOT_SENT_CODE,
        } => Err(ProtocolError::NotConnected.into()),
        SendState::Failed { code } => Err(ProtocolError::Refused { code }.into()),
    }
}

fn parse_request(request: &Redacted) -> Option<(SessionName, ChatId, &str)> {
    let (session, rest) = request.expose().split_once('\n')?;
    let (chat, text) = rest.split_once('\n')?;
    Some((
        SessionName::try_from(session).ok()?,
        ChatId::try_from(chat).ok()?,
        text,
    ))
}

enum Payload<'a> {
    Text(&'a str),
    Media(&'a OutboundMedia),
}

pub struct Messages {
    protocol: Arc<dyn Protocol>,
    ledger: Arc<dyn Idempotency>,
    recent: Arc<dyn MessageStore>,
    clock: Arc<dyn Clock>,
    resend_pending: bool,
}

impl Messages {
    #[must_use]
    pub fn new(
        protocol: Arc<dyn Protocol>,
        ledger: Arc<dyn Idempotency>,
        recent: Arc<dyn MessageStore>,
        clock: Arc<dyn Clock>,
        resend_pending: bool,
    ) -> Self {
        Self {
            protocol,
            ledger,
            recent,
            clock,
            resend_pending,
        }
    }

    pub async fn send_text(
        &self,
        session: &SessionName,
        chat: &ChatId,
        text: &str,
        key_id: &str,
        key: Option<&str>,
    ) -> Result<Sent, MessageError> {
        self.send(session, chat, &Payload::Text(text), key_id, key)
            .await
    }

    pub async fn send_media(
        &self,
        session: &SessionName,
        chat: &ChatId,
        media: &OutboundMedia,
        key_id: &str,
        key: Option<&str>,
    ) -> Result<Sent, MessageError> {
        self.send(session, chat, &Payload::Media(media), key_id, key)
            .await
    }

    async fn dispatch(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: &MessageId,
        payload: &Payload<'_>,
    ) -> Result<(), ProtocolError> {
        match payload {
            Payload::Text(text) => self.protocol.send_text(session, chat, id, text).await,
            Payload::Media(media) => self.protocol.send_media(session, chat, id, media).await,
        }
    }

    async fn send(
        &self,
        session: &SessionName,
        chat: &ChatId,
        payload: &Payload<'_>,
        key_id: &str,
        key: Option<&str>,
    ) -> Result<Sent, MessageError> {
        let now = self.clock.now_millis();
        let bare = MessageId::try_from(new_bare_id())?;
        let id = MessageId::try_from(format!("true_{chat}_{bare}"))?;
        let Some(key) = key.map(|key| SendKey {
            key_id: key_id.to_owned(),
            session: session.clone(),
            key: key.to_owned(),
        }) else {
            self.dispatch(session, chat, &bare, payload).await?;
            self.remember_sent(session, chat, bare, now).await;
            return Ok(Sent { id, at_millis: now });
        };
        let request = match payload {
            Payload::Text(text) if self.resend_pending => {
                Some(Redacted::new(format!("{session}\n{chat}\n{text}")))
            }
            _ => None,
        };
        if let Reservation::Existing(record) =
            self.ledger.begin(&key, &id, request.as_ref(), now).await?
        {
            return replay(record);
        }
        let outcome = self.dispatch(session, chat, &bare, payload).await;
        let settled = self.settle(&key, outcome_state(&outcome)).await;
        if outcome.is_ok() {
            if let Err(error) = settled {
                tracing::warn!(%error, "an accepted send could not be settled in the ledger");
            }
        } else {
            settled?;
        }
        outcome?;
        self.remember_sent(session, chat, bare, now).await;
        Ok(Sent { id, at_millis: now })
    }

    async fn settle(&self, key: &SendKey, state: SendState) -> Result<(), StoreError> {
        let mut delay = SETTLE_BACKOFF;
        for attempt in 1..=SETTLE_ATTEMPTS {
            match self.ledger.finish(key, state.clone()).await {
                Err(error) if attempt == SETTLE_ATTEMPTS => return Err(error),
                Err(_) => {
                    self.clock.sleep(delay).await;
                    delay *= 4;
                }
                Ok(()) => break,
            }
        }
        Ok(())
    }

    async fn remember_sent(
        &self,
        session: &SessionName,
        chat: &ChatId,
        id: MessageId,
        at_millis: UnixMillis,
    ) {
        let message = RecentMessage {
            id,
            from_me: true,
            at_secs: at_millis / 1000,
        };
        let _ = self.recent.record(session, chat, &message).await;
    }

    pub async fn record_event(
        &self,
        session: &SessionName,
        event: &ProtocolEvent,
    ) -> Result<(), StoreError> {
        record_event(&*self.recent, session, event).await
    }

    pub async fn mark_seen(
        &self,
        session: &SessionName,
        chat: &ChatId,
        ids: &[MessageId],
    ) -> Result<(), MessageError> {
        let ids: Vec<MessageId> = if ids.is_empty() {
            self.recent
                .recent(session, chat, SEEN_LOOKBACK)
                .await?
                .into_iter()
                .filter(|message| !message.from_me)
                .map(|message| message.id)
                .collect()
        } else {
            ids.iter().map(bare_id).collect()
        };
        self.protocol.mark_seen(session, chat, &ids).await?;
        Ok(())
    }

    pub async fn status(&self, key_id: &str, key: &str) -> Result<Option<SendRecord>, StoreError> {
        self.ledger.get(key_id, key).await
    }

    pub async fn recover(&self) -> Result<(), MessageError> {
        for (key, record) in self.ledger.pending().await? {
            let resend = self
                .resend_pending
                .then(|| record.request.as_ref().and_then(parse_request))
                .flatten();
            let state = match resend {
                Some((session, chat, text)) => {
                    let outcome = self
                        .protocol
                        .send_text(&session, &chat, &bare_id(&record.message_id), text)
                        .await;
                    outcome_state(&outcome)
                }
                None => SendState::Unknown,
            };
            self.ledger.finish(&key, state).await?;
        }
        Ok(())
    }

    pub async fn sweep(&self) -> Result<u64, StoreError> {
        let oldest_kept = self.clock.now_millis().saturating_sub(KEY_TTL_MILLIS);
        let keys = self.ledger.sweep(oldest_kept).await?;
        let messages = self.recent.sweep(oldest_kept / 1000).await?;
        Ok(keys + messages)
    }
}

#[must_use]
pub fn recent_rows(events: &[ProtocolEvent]) -> Vec<(ChatId, RecentMessage)> {
    events
        .iter()
        .filter_map(|event| match event {
            ProtocolEvent::Message {
                id,
                chat,
                from_me,
                timestamp_secs,
                ..
            } => Some((
                chat.clone(),
                RecentMessage {
                    id: id.clone(),
                    from_me: *from_me,
                    at_secs: *timestamp_secs,
                },
            )),
            _ => None,
        })
        .collect()
}

pub async fn record_event(
    recent: &dyn MessageStore,
    session: &SessionName,
    event: &ProtocolEvent,
) -> Result<(), StoreError> {
    if let ProtocolEvent::Message {
        id,
        chat,
        from_me,
        timestamp_secs,
        ..
    } = event
    {
        let message = RecentMessage {
            id: id.clone(),
            from_me: *from_me,
            at_secs: *timestamp_secs,
        };
        recent.record(session, chat, &message).await?;
    }
    Ok(())
}
