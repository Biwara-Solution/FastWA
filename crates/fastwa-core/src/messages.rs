use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use crate::domain::{ChatId, DomainError, MessageId, SessionName};
use crate::port::{
    Clock, Idempotency, Protocol, ProtocolError, Redacted, Reservation, SendRecord, SendState,
    StoreError, UnixMillis,
};

pub const KEY_TTL_MILLIS: UnixMillis = 7 * 24 * 60 * 60 * 1000;
pub const NOT_SENT_CODE: u16 = 0;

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
        Err(ProtocolError::NotConnected) => SendState::Failed {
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

pub struct Messages {
    protocol: Arc<dyn Protocol>,
    ledger: Arc<dyn Idempotency>,
    clock: Arc<dyn Clock>,
    resend_pending: bool,
}

impl Messages {
    #[must_use]
    pub fn new(
        protocol: Arc<dyn Protocol>,
        ledger: Arc<dyn Idempotency>,
        clock: Arc<dyn Clock>,
        resend_pending: bool,
    ) -> Self {
        Self {
            protocol,
            ledger,
            clock,
            resend_pending,
        }
    }

    pub async fn send_text(
        &self,
        session: &SessionName,
        chat: &ChatId,
        text: &str,
        key: Option<&str>,
    ) -> Result<Sent, MessageError> {
        let now = self.clock.now_millis();
        let bare = MessageId::try_from(new_bare_id())?;
        let id = MessageId::try_from(format!("true_{chat}_{bare}"))?;
        let Some(key) = key else {
            self.protocol.send_text(session, chat, &bare, text).await?;
            return Ok(Sent { id, at_millis: now });
        };
        let request = self
            .resend_pending
            .then(|| Redacted::new(format!("{session}\n{chat}\n{text}")));
        if let Reservation::Existing(record) =
            self.ledger.begin(key, &id, request.as_ref(), now).await?
        {
            return replay(record);
        }
        let outcome = self.protocol.send_text(session, chat, &bare, text).await;
        self.ledger.finish(key, outcome_state(&outcome)).await?;
        outcome?;
        Ok(Sent { id, at_millis: now })
    }

    pub async fn status(&self, key: &str) -> Result<Option<SendRecord>, StoreError> {
        self.ledger.get(key).await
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
        self.ledger.sweep(oldest_kept).await
    }
}
