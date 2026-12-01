use std::time::Duration;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fastwa_core::media::{MediaError, PrepareError};
use fastwa_core::messages::MessageError;
use fastwa_core::port::{ConvertError, ProtocolError, SpoolError, StoreError};
use fastwa_core::sessions::SessionError;
use serde_json::json;

const CONVERSION_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Unauthorized")]
    Unauthorized,
    #[error("this key may not use this route")]
    Forbidden,
    #[error("the master key does not open this store")]
    WrongMasterKey,
    #[error("the store is sealed; send the master key to POST /api/v2/unseal")]
    Sealed,
    #[error("too many requests; retry after {} seconds", .0.as_secs())]
    RateLimited(Duration),
    #[error("the key reached its daily send cap; retry after {} seconds", .0.as_secs())]
    SendCapReached(Duration),
    #[error("{0}")]
    BadRequest(String),
    #[error("the request body is larger than the configured cap")]
    PayloadTooLarge,
    #[error("the upload was too slow or stalled, and was cut")]
    RequestTimeout,
    #[error("the media spool is full; retry later")]
    SpoolFull,
    #[error("{0}")]
    Invalid(String),
    #[error("not found")]
    NotFound,
    #[error("this WAHA route is not provided by FastWA; see docs/api/unsupported.md")]
    NotProvided,
    #[error("{0}")]
    Conflict(String),
    #[error("protocol failed: {0}")]
    Protocol(#[from] ProtocolError),
    #[error(
        "this worker takes no new sessions or media now: it is above its memory or disk limit, or it is shutting down"
    )]
    AtCapacity,
    #[error("internal error")]
    Internal,
}

impl ApiError {
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden | Self::WrongMasterKey => StatusCode::FORBIDDEN,
            Self::Sealed | Self::AtCapacity | Self::SpoolFull => StatusCode::SERVICE_UNAVAILABLE,
            Self::RateLimited(_) | Self::SendCapReached(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::RequestTimeout => StatusCode::REQUEST_TIMEOUT,
            Self::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::NotProvided => StatusCode::NOT_IMPLEMENTED,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Protocol(_) => StatusCode::BAD_GATEWAY,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn internal(error: &dyn std::fmt::Display) -> Self {
        tracing::error!(%error, "request failed");
        Self::Internal
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Sealed => Self::Sealed,
            StoreError::Failed(_) => Self::internal(&error),
        }
    }
}

impl From<fastwa_store::Error> for ApiError {
    fn from(error: fastwa_store::Error) -> Self {
        match error {
            fastwa_store::Error::Sealed => Self::Sealed,
            fastwa_store::Error::WrongMasterKey => Self::WrongMasterKey,
            fastwa_store::Error::NoSuchSession => Self::NotFound,
            fastwa_store::Error::SendCapReached { retry_after_secs } => {
                Self::SendCapReached(Duration::from_secs(retry_after_secs))
            }
            other => Self::internal(&other),
        }
    }
}

impl From<SessionError> for ApiError {
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Store(error) => error.into(),
            SessionError::Protocol(error) => error.into(),
        }
    }
}

impl From<SpoolError> for ApiError {
    fn from(error: SpoolError) -> Self {
        match error {
            SpoolError::Full => Self::SpoolFull,
            other => Self::internal(&other),
        }
    }
}

impl From<PrepareError> for ApiError {
    fn from(error: PrepareError) -> Self {
        match error {
            PrepareError::Media(MediaError::TooLarge { .. }) => Self::PayloadTooLarge,
            PrepareError::Spool(error) => error.into(),
            PrepareError::Convert(ConvertError::Failed(_)) => Self::internal(&error),
            PrepareError::Convert(ConvertError::Busy) => Self::RateLimited(CONVERSION_RETRY),
            PrepareError::Convert(ConvertError::NoHeadroom) => Self::AtCapacity,
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<MessageError> for ApiError {
    fn from(error: MessageError) -> Self {
        match error {
            MessageError::Pending => Self::Conflict(error.to_string()),
            MessageError::Unknown => {
                Self::Conflict(format!("{error}; read it from GET /api/v2/sends/{{key}}"))
            }
            MessageError::Id(_) => Self::Internal,
            MessageError::Store(error) => error.into(),
            MessageError::Protocol(error) => error.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = json!({
            "statusCode": status.as_u16(),
            "message": self.to_string(),
            "error": status.canonical_reason().unwrap_or("Error"),
        });
        let mut response = (status, Json(body)).into_response();
        if let Self::RateLimited(wait) | Self::SendCapReached(wait) = self
            && let Ok(seconds) = HeaderValue::from_str(&wait.as_secs().max(1).to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, seconds);
        }
        response
    }
}
