#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;

use fastwa_mcp::config::Config;
use fastwa_mcp::rpc::Server;
use fastwa_mcp::{http, stdio};

#[tokio::main(flavor = "current_thread")]
async fn serve_http(server: Arc<Server>, config: &Config) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;
    axum::serve(listener, http::router(server, config)).await
}

fn main() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("fastwa-mcp: {error}");
            return ExitCode::from(2);
        }
    };
    let mode = std::env::args().nth(1);
    if !matches!(mode.as_deref(), None | Some("stdio" | "http")) {
        eprintln!("usage: fastwa-mcp [stdio|http]");
        return ExitCode::from(2);
    }
    let server = Arc::new(Server::new(config.clone()));
    if let Err(error) = server.refresh() {
        eprintln!("fastwa-mcp: the key could not be read, retrying on the next call: {error}");
    }
    let outcome = match mode.as_deref() {
        Some("http") => serve_http(server, &config),
        _ => stdio::run(&server),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fastwa-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}
