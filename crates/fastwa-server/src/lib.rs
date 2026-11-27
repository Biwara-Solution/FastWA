#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

pub mod config;
pub mod logging;
pub mod serve;
pub mod shell;
pub mod state;

use axum::Router;

pub use state::AppState;

pub fn router(state: AppState) -> Router {
    shell::routes().with_state(state)
}
