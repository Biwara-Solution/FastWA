#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;

use fastwa_mcp::config::Config;
use fastwa_mcp::rpc::Server;
use fastwa_mcp::{http, logging, stdio};

#[tokio::main(flavor = "current_thread")]
async fn serve_http(server: Arc<Server>, config: &Config) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;
    axum::serve(listener, http::router(server, config)).await
}

fn main() -> ExitCode {
    logging::init();
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "configuration is not valid");
            return ExitCode::from(2);
        }
    };
    let mode = std::env::args().nth(1);
    if !matches!(mode.as_deref(), None | Some("stdio" | "http")) {
        tracing::error!("usage: fastwa-mcp [stdio|http]");
        return ExitCode::from(2);
    }
    let server = Arc::new(Server::new(config.clone()));
    if let Err(error) = server.refresh() {
        tracing::warn!(%error, "the key could not be read, retrying on the next call");
    }
    if mode.as_deref() == Some("http") && config.bearer.is_none() {
        tracing::error!(
            "set FASTWA_MCP_BEARER, the token HTTP clients present, apart from the FastWA key"
        );
        return ExitCode::from(2);
    }
    let outcome = match mode.as_deref() {
        Some("http") => serve_http(server, &config),
        _ => stdio::run(&server),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "stopped");
            ExitCode::FAILURE
        }
    }
}
