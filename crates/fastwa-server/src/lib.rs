#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

pub mod access;
pub mod audit;
pub mod auth;
pub mod backup;
pub mod channels;
pub mod chats;
pub mod clock;
pub mod config;
pub mod contacts;
pub mod content;
pub mod convert;
pub mod dead_letters;
pub mod dial;
pub mod directory;
pub mod error;
pub mod files;
pub mod groups;
pub mod groups_admin;
pub mod hardening;
pub mod healthcheck;
pub mod json;
pub mod keys;
pub mod lane;
pub mod logging;
pub mod maintenance;
pub mod media;
pub mod messages;
pub mod metrics;
pub mod moves;
pub mod multipart;
pub mod pairing;
pub mod presence;
pub mod profile;
pub mod request_id;
pub mod requests;
pub mod resources;
pub mod sandbox;
pub mod scopes;
pub mod sending;
pub mod serve;
pub mod sessions;
pub mod shell;
pub mod spool;
pub mod state;
pub mod status;
pub mod supervisor;
pub mod thumbnail;
pub mod unseal;
pub mod unsupported;
pub mod webhook_stats;
pub mod webhooks;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::{from_fn, from_fn_with_state};

pub use error::ApiError;
pub use state::AppState;

async fn unknown_route(method: axum::http::Method, uri: axum::http::Uri) -> ApiError {
    if unsupported::is_not_provided(method.as_str(), uri.path()) {
        ApiError::NotProvided
    } else {
        ApiError::NotFound
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(shell::routes())
        .merge(unseal::routes())
        .merge(backup::routes())
        .merge(audit::routes())
        .merge(moves::routes())
        .merge(keys::routes())
        .merge(dead_letters::routes())
        .merge(sessions::routes())
        .merge(pairing::routes())
        .merge(sending::routes())
        .merge(content::routes())
        .merge(groups_admin::routes())
        .merge(profile::routes())
        .merge(chats::routes())
        .merge(directory::routes())
        .merge(status::routes())
        .merge(channels::routes())
        .merge(media::routes(state.config.max_media_bytes))
        .merge(files::routes())
        .merge(messages::routes())
        .merge(contacts::routes())
        .merge(groups::routes())
        .merge(presence::routes())
        .fallback(unknown_route)
        .layer(from_fn_with_state(state.clone(), auth::require_key))
        .layer(DefaultBodyLimit::max(state.config.max_body_bytes))
        .layer(from_fn(request_id::request_id))
        .with_state(state)
}
