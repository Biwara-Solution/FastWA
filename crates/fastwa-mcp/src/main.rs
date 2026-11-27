#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;

use fastwa_mcp::config::Config;
use fastwa_mcp::rpc::Server;
use fastwa_mcp::{http, stdio};

#[tokio::main(flavor = "current_thread")]
async fn serve_http(config: &Config) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;
    let app = http::router(Arc::new(Server::new(config.clone())), config);
    axum::serve(listener, app).await
}

fn main() -> ExitCode {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("fastwa-mcp: {error}");
            return ExitCode::from(2);
        }
    };
    let outcome = match std::env::args().nth(1).as_deref() {
        None | Some("stdio") => stdio::run(&Server::new(config)),
        Some("http") => serve_http(&config),
        Some(_) => {
            eprintln!("usage: fastwa-mcp [stdio|http]");
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fastwa-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}
