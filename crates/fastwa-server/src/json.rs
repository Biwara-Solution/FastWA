use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use zeroize::Zeroize;

use crate::error::ApiError;

pub const MAX_JSON_DEPTH: usize = 32;

fn nests_deeper_than(body: &[u8], limit: usize) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0_usize, false, false);
    for &byte in body {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        let body =
            Bytes::from_request(request, state)
                .await
                .map_err(|rejection| match rejection.status() {
                    StatusCode::PAYLOAD_TOO_LARGE => ApiError::PayloadTooLarge,
                    _ => ApiError::BadRequest("the request body could not be read".into()),
                })?;
        if nests_deeper_than(&body, MAX_JSON_DEPTH) {
            return Err(ApiError::BadRequest(format!(
                "the request body nests deeper than {MAX_JSON_DEPTH} levels"
            )));
        }
        let parsed = serde_json::from_slice(&body).map(Self).map_err(|error| {
            if error.is_data() {
                ApiError::Invalid(error.to_string())
            } else {
                ApiError::BadRequest("the request body is not valid JSON".into())
            }
        });
        if let Ok(mut bytes) = body.try_into_mut() {
            bytes[..].zeroize();
        }
        parsed
    }
}
