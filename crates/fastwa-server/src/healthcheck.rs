use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use crate::config::DEFAULT_BIND;

const TIMEOUT: Duration = Duration::from_secs(3);
const ANSWER_LIMIT: usize = 1024;
const HEADERS_END: &[u8] = b"\r\n\r\n";

#[derive(Debug, thiserror::Error)]
pub enum HealthError {
    #[error("FASTWA_BIND is not an address with a port")]
    BadBind,
    #[error("the health request failed: {0}")]
    Io(#[from] io::Error),
    #[error("/healthz did not answer 200")]
    NotOk,
}

#[must_use]
pub fn dial_address(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(ANSWER_LIMIT);
    let mut chunk = [0_u8; 256];
    while head.len() < ANSWER_LIMIT
        && !head
            .windows(HEADERS_END.len())
            .any(|end| end == HEADERS_END)
    {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    Ok(head)
}

pub fn healthcheck(bind: &str) -> Result<(), HealthError> {
    let dial = dial_address(bind.parse().map_err(|_| HealthError::BadBind)?);
    let mut stream = TcpStream::connect_timeout(&dial, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let request = format!("GET /healthz HTTP/1.0\r\nHost: {dial}\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    let answer = read_head(&mut stream)?;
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
