use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::domain::SessionStatus;
use qrcode::{Color, QrCode};
use serde::Deserialize;
use serde_json::json;

use crate::access::session_in;
use crate::error::ApiError;
use crate::json::ApiJson;
use crate::sessions::existing;
use crate::state::AppState;

const MODULE_PIXELS: usize = 8;
const QUIET_MODULES: usize = 4;
const PHONE_DIGITS: std::ops::RangeInclusive<usize> = 7..=15;
const PNG: &str = "image/png";

#[derive(Deserialize)]
struct QrQuery {
    format: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodeIn {
    phone_number: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/{session}/auth/qr", get(qr))
        .route("/api/{session}/auth/request-code", post(request_code))
        .route_layer(from_fn(no_store))
}

async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn render_png(value: &str) -> Result<Vec<u8>, ApiError> {
    let code = QrCode::new(value.as_bytes()).map_err(|_| ApiError::Internal)?;
    let modules = code.width();
    let colors = code.to_colors();
    let side = (modules + 2 * QUIET_MODULES) * MODULE_PIXELS;
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        for x in 0..side {
            let module = |axis: usize| (axis / MODULE_PIXELS).checked_sub(QUIET_MODULES);
            let dark = module(x)
                .zip(module(y))
                .filter(|&(column, row)| column < modules && row < modules)
                .is_some_and(|(column, row)| colors[row * modules + column] == Color::Dark);
            pixels.push(if dark { 0 } else { 255 });
        }
    }
    let side = u32::try_from(side).map_err(|_| ApiError::Internal)?;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, side, side);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .map_err(|_| ApiError::Internal)?;
    Ok(bytes)
}

async fn qr(
    State(state): State<AppState>,
    Path(session): Path<String>,
    query: Result<Query<QrQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(query) =
        query.map_err(|_| ApiError::Invalid("format must be image or raw".into()))?;
    let raw = match query.format.as_deref() {
        None | Some("image") => false,
        Some("raw") => true,
        Some(_) => return Err(ApiError::Invalid("format must be image or raw".into())),
    };
    let name = session_in(&state, &session, &[SessionStatus::ScanQrCode]).await?;
    let qr = state
        .sessions
        .qr(&name)
        .ok_or_else(|| ApiError::Invalid("no current QR code; wait for the next one".into()))?;
    if raw {
        return Ok(Json(json!({"value": qr.expose()})).into_response());
    }
    let image = render_png(qr.expose())?;
    if headers
        .get(header::ACCEPT)
        .is_some_and(|accept| accept == "application/json")
    {
        return Ok(Json(json!({"mimetype": PNG, "data": STANDARD.encode(image)})).into_response());
    }
    Ok(([(header::CONTENT_TYPE, PNG)], image).into_response())
}

async fn request_code(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(request): ApiJson<CodeIn>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    existing(&state, &session).await?;
    let phone = request.phone_number;
    if !PHONE_DIGITS.contains(&phone.len()) || !phone.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ApiError::Invalid(
            "phoneNumber must be 7 to 15 digits with the country code and no symbols".into(),
        ));
    }
    let name = session_in(&state, &session, &[SessionStatus::ScanQrCode]).await?;
    let code = state.protocol.request_pair_code(&name, &phone).await?;
    Ok((StatusCode::CREATED, Json(json!({"code": code.expose()}))))
}
