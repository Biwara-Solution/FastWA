use std::io;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::transport::{BUFFER_BYTES, Dialer, Duplex};

const HEAD_LIMIT: usize = 8192;

#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    #[error("the proxy setting is not valid")]
    Invalid,
    #[error("the proxy could not be reached")]
    Unreachable(#[from] io::Error),
    #[error("the proxy refused the connection")]
    Refused,
}

#[derive(Deserialize)]
struct Stored {
    server: String,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Socks5,
    Http,
}

#[derive(Clone)]
pub struct ProxyEndpoint {
    scheme: Scheme,
    host: String,
    port: u16,
    credentials: Option<(String, String)>,
}

impl ProxyEndpoint {
    pub fn parse(stored: &str) -> Result<Self, ProxyError> {
        let stored: Stored = serde_json::from_str(stored).map_err(|_| ProxyError::Invalid)?;
        let server = stored.server.trim();
        let (scheme, address) = if let Some(rest) = server
            .strip_prefix("socks5://")
            .or_else(|| server.strip_prefix("socks5h://"))
        {
            (Scheme::Socks5, rest)
        } else if let Some(rest) = server.strip_prefix("http://") {
            (Scheme::Http, rest)
        } else if server.contains("://") {
            return Err(ProxyError::Invalid);
        } else {
            (Scheme::Http, server)
        };
        let (host, port) = address.rsplit_once(':').ok_or(ProxyError::Invalid)?;
        let port: u16 = port.parse().map_err(|_| ProxyError::Invalid)?;
        if host.is_empty() || host.contains('/') {
            return Err(ProxyError::Invalid);
        }
        let credentials = stored
            .username
            .filter(|username| !username.is_empty())
            .map(|username| (username, stored.password.unwrap_or_default()));
        Ok(Self {
            scheme,
            host: host.to_owned(),
            port,
            credentials,
        })
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn agent(&self) -> Result<ureq::Agent, ProxyError> {
        let protocol = match self.scheme {
            Scheme::Socks5 => ureq::ProxyProtocol::Socks5h,
            Scheme::Http => ureq::ProxyProtocol::Http,
        };
        let mut builder = ureq::Proxy::builder(protocol)
            .host(&self.host)
            .port(self.port);
        if let Some((username, password)) = &self.credentials {
            builder = builder.username(username).password(password);
        }
        let proxy = builder.build().map_err(|_| ProxyError::Invalid)?;
        Ok(ureq::Agent::config_builder()
            .proxy(Some(proxy))
            .input_buffer_size(BUFFER_BYTES)
            .output_buffer_size(BUFFER_BYTES)
            .build()
            .into())
    }

    pub async fn connect(
        &self,
        dialer: &dyn Dialer,
        host: &str,
        port: u16,
    ) -> Result<Box<dyn Duplex>, ProxyError> {
        let mut stream = dialer.dial(&self.address()).await?;
        let credentials = self
            .credentials
            .as_ref()
            .map(|(username, password)| (username.as_str(), password.as_str()));
        match self.scheme {
            Scheme::Socks5 => socks5(&mut stream, credentials, host, port).await?,
            Scheme::Http => http_connect(&mut stream, credentials, host, port).await?,
        }
        Ok(stream)
    }
}

fn counted(text: &str) -> Result<(u8, &[u8]), ProxyError> {
    let length = u8::try_from(text.len()).map_err(|_| ProxyError::Invalid)?;
    Ok((length, text.as_bytes()))
}

async fn socks5<S>(
    stream: &mut S,
    credentials: Option<(&str, &str)>,
    host: &str,
    port: u16,
) -> Result<(), ProxyError>
where
    S: AsyncRead + AsyncWrite + Unpin + ?Sized,
{
    let greeting: &[u8] = if credentials.is_some() {
        &[5, 2, 0, 2]
    } else {
        &[5, 1, 0]
    };
    stream.write_all(greeting).await?;
    let mut chosen = [0u8; 2];
    stream.read_exact(&mut chosen).await?;
    match (chosen, credentials) {
        ([5, 0], _) => {}
        ([5, 2], Some((username, password))) => {
            let (username_length, username) = counted(username)?;
            let (password_length, password) = counted(password)?;
            let mut request = vec![1, username_length];
            request.extend_from_slice(username);
            request.push(password_length);
            request.extend_from_slice(password);
            stream.write_all(&request).await?;
            let mut answer = [0u8; 2];
            stream.read_exact(&mut answer).await?;
            if answer[1] != 0 {
                return Err(ProxyError::Refused);
            }
        }
        _ => return Err(ProxyError::Refused),
    }
    let (host_length, host) = counted(host)?;
    let mut request = vec![5, 1, 0, 3, host_length];
    request.extend_from_slice(host);
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await?;
    if head[1] != 0 {
        return Err(ProxyError::Refused);
    }
    let bound_length = match head[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(stream.read_u8().await?),
        _ => return Err(ProxyError::Refused),
    };
    let mut bound = vec![0u8; bound_length + 2];
    stream.read_exact(&mut bound).await?;
    Ok(())
}

async fn http_connect<S>(
    stream: &mut S,
    credentials: Option<(&str, &str)>,
    host: &str,
    port: u16,
) -> Result<(), ProxyError>
where
    S: AsyncRead + AsyncWrite + Unpin + ?Sized,
{
    let authorization = credentials.map_or_else(String::new, |(username, password)| {
        let token = STANDARD.encode(format!("{username}:{password}"));
        format!("Proxy-Authorization: Basic {token}\r\n")
    });
    let request =
        format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{authorization}\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
        if head.len() > HEAD_LIMIT {
            return Err(ProxyError::Refused);
        }
    }
    if head.starts_with(b"HTTP/1.1 200") || head.starts_with(b"HTTP/1.0 200") {
        Ok(())
    } else {
        Err(ProxyError::Refused)
    }
}
