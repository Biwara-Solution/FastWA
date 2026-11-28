use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use crate::config::DEFAULT_BIND;

const TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST: &[u8] = b"GET /healthz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n";
const ANSWER_LIMIT: u64 = 1024;

#[derive(Debug, thiserror::Error)]
pub enum HealthError {
    #[error("FASTWA_BIND is not an address with a port")]
    BadBind,
    #[error("the health request failed: {0}")]
    Io(#[from] io::Error),
    #[error("/healthz did not answer 200")]
    NotOk,
}

pub fn healthcheck(bind: &str) -> Result<(), HealthError> {
    let port = bind
        .parse::<SocketAddr>()
        .map_err(|_| HealthError::BadBind)?
        .port();
    let mut stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(REQUEST)?;
    let mut answer = Vec::new();
    stream.take(ANSWER_LIMIT).read_to_end(&mut answer)?;
    let status = String::from_utf8_lossy(&answer)
        .split_whitespace()
        .nth(1)
        .map(str::to_owned);
    if status.as_deref() == Some("200") {
        Ok(())
    } else {
        Err(HealthError::NotOk)
    }
}

#[must_use]
pub fn run() -> ExitCode {
    let bind = std::env::var("FASTWA_BIND").unwrap_or_else(|_| DEFAULT_BIND.to_owned());
    match healthcheck(&bind) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
