use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::domain::{ChatId, DomainError, MessageId, SessionName};
use crate::port::{
    Clock, Idempotency, MessageStore, Outbound, OutboundMedia, Protocol, ProtocolError,
    ProtocolEvent, RecentMessage, Redacted, Reservation, SendKey, SendRecord, SendState,
    StoreError, UnixMillis,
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
    Outbound(&'a Outbound),
}

impl Payload<'_> {
    fn kind(&self) -> usize {
        match self {
            Payload::Text(_) => 0,
            Payload::Media(_) => 1,
            Payload::Outbound(_) => 2,
        }
    }
}

pub const SEND_KINDS: [&str; 3] = ["text", "media", "content"];
pub const SEND_OUTCOMES: [&str; 4] = ["sent", "refused", "not_connected", "unknown"];
pub const SEND_BUCKETS: [f64; 8] = [0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0];

#[derive(Default)]
pub struct SendStats {
    outcomes: [[AtomicU64; 4]; 3],
    buckets: [AtomicU64; 9],
    micros: AtomicU64,
}

impl SendStats {
    fn record(&self, kind: usize, state: &SendState, took: Duration) {
        let outcome = match state {
            SendState::Sent | SendState::Pending => 0,
            SendState::Failed {
                code: NOT_SENT_CODE,
            } => 2,
            SendState::Failed { .. } => 1,
            SendState::Unknown => 3,
        };
        self.outcomes[kind][outcome].fetch_add(1, Ordering::Relaxed);
        let seconds = took.as_secs_f64();
        let bucket = SEND_BUCKETS
            .iter()
            .position(|bound| seconds <= *bound)
            .unwrap_or(SEND_BUCKETS.len());
        self.buckets[bucket].fetch_add(1, Ordering::Relaxed);
        self.micros.fetch_add(
            u64::try_from(took.as_micros()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    #[must_use]
    pub fn count(&self, kind: usize, outcome: usize) -> u64 {
        self.outcomes[kind][outcome].load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn cumulative_buckets(&self) -> [u64; 9] {
        let mut total = 0;
        let mut out = [0; 9];
        for (slot, bucket) in out.iter_mut().zip(&self.buckets) {
            total += bucket.load(Ordering::Relaxed);
            *slot = total;
        }
        out
    }

    #[must_use]
    pub fn duration_sum_seconds(&self) -> f64 {
        Duration::from_micros(self.micros.load(Ordering::Relaxed)).as_secs_f64()
    }
}

pub struct Messages {
    protocol: Arc<dyn Protocol>,
    ledger: Arc<dyn Idempotency>,
    recent: Arc<dyn MessageStore>,
    clock: Arc<dyn Clock>,
    resend_pending: bool,
    stats: Arc<SendStats>,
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
            stats: Arc::default(),
        }
    }

    #[must_use]
    pub fn stats(&self) -> &Arc<SendStats> {
        &self.stats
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

    pub async fn send_outbound(
        &self,
        session: &SessionName,
        chat: &ChatId,
        message: &Outbound,
        key_id: &str,
        key: Option<&str>,
    ) -> Result<Sent, MessageError> {
        self.send(session, chat, &Payload::Outbound(message), key_id, key)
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
            Payload::Outbound(message) => {
                self.protocol.send_content(session, chat, id, message).await
            }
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
        let started = Instant::now();
        let now = self.clock.now_millis();
        let bare = MessageId::try_from(new_bare_id())?;
        let id = MessageId::try_from(format!("true_{chat}_{bare}"))?;
        let Some(key) = key.map(|key| SendKey {
            key_id: key_id.to_owned(),
            session: session.clone(),
            key: key.to_owned(),
        }) else {
            let outcome = self.dispatch(session, chat, &bare, payload).await;
            self.stats
                .record(payload.kind(), &outcome_state(&outcome), started.elapsed());
            outcome?;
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
        let state = outcome_state(&outcome);
        self.stats.record(payload.kind(), &state, started.elapsed());
        let settled = self.settle(&key, state).await;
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
                    match outcome {
                        Err(ProtocolError::NotConnected) => SendState::Unknown,
                        other => outcome_state(&other),
                    }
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
