use std::sync::Arc;

use anyhow::{Result, bail};
use http::HeaderValue;
use http::header::ORIGIN;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_websockets::{ClientBuilder, Config};
use whatsapp_rust::async_trait;
use whatsapp_rust::transport::{
    Connector, Transport, TransportEvent, TransportFactory, default_tls_connector, from_websocket,
};
use whatsapp_rust::wacore::net::{WHATSAPP_WEB_ORIGIN, WHATSAPP_WEB_WS_URL};

const HEAD_LIMIT: usize = 8192;

#[derive(Clone)]
pub enum Proxy {
    Socks5(String),
    HttpConnect(String),
}

impl Proxy {
    pub fn parse(url: &str) -> Result<Self> {
        if let Some(address) = url.strip_prefix("socks5://") {
            Ok(Self::Socks5(address.to_owned()))
        } else if let Some(address) = url.strip_prefix("http://") {
            Ok(Self::HttpConnect(address.to_owned()))
        } else {
            bail!("proxy url must start with socks5:// or http://, credentials are not supported")
        }
    }

    pub fn url_for_ureq(&self) -> String {
        match self {
            Self::Socks5(address) => format!("socks5h://{address}"),
            Self::HttpConnect(address) => format!("http://{address}"),
        }
    }

    async fn connect(&self, host: &str, port: u16) -> Result<TcpStream> {
        match self {
            Self::Socks5(address) => socks5_connect(address, host, port).await,
            Self::HttpConnect(address) => http_connect(address, host, port).await,
        }
    }
}

async fn socks5_connect(proxy: &str, host: &str, port: u16) -> Result<TcpStream> {
    let mut tcp = TcpStream::connect(proxy).await?;
    tcp.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    tcp.read_exact(&mut method).await?;
    if method != [5, 0] {
        bail!("the proxy does not accept socks5 without credentials");
    }
    let name = host.as_bytes();
    let mut request = vec![5, 1, 0, 3, u8::try_from(name.len())?];
    request.extend_from_slice(name);
    request.extend_from_slice(&port.to_be_bytes());
    tcp.write_all(&request).await?;
    let mut head = [0u8; 4];
    tcp.read_exact(&mut head).await?;
    if head[1] != 0 {
        bail!(
            "the proxy refused the connection with socks5 code {}",
            head[1]
        );
    }
    let address_len = match head[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(tcp.read_u8().await?),
        other => bail!("unknown socks5 address type {other}"),
    };
    let mut rest = vec![0u8; address_len + 2];
    tcp.read_exact(&mut rest).await?;
    Ok(tcp)
}

async fn http_connect(proxy: &str, host: &str, port: u16) -> Result<TcpStream> {
    let mut tcp = TcpStream::connect(proxy).await?;
    tcp.write_all(
        format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n").as_bytes(),
    )
    .await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(tcp.read_u8().await?);
        if head.len() > HEAD_LIMIT {
            bail!("the proxy answer is longer than {HEAD_LIMIT} bytes");
        }
    }
    let status = String::from_utf8_lossy(&head);
    if !(status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.0 200")) {
        bail!("the proxy refused CONNECT");
    }
    Ok(tcp)
}

fn split_url(url: &str) -> Result<(bool, String, u16)> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("wss://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("ws://") {
        (false, rest)
    } else {
        bail!("the websocket url must start with ws:// or wss://");
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rsplit_once(':') {
        Some((host, port)) => Ok((secure, host.to_owned(), port.parse()?)),
        None => Ok((secure, authority.to_owned(), if secure { 443 } else { 80 })),
    }
}

pub struct SpikeTransportFactory {
    pub url: String,
    pub proxy: Option<Proxy>,
    pub ws: Config,
}

impl Default for SpikeTransportFactory {
    fn default() -> Self {
        Self {
            url: WHATSAPP_WEB_WS_URL.to_owned(),
            proxy: None,
            ws: Config::default(),
        }
    }
}

#[async_trait]
impl TransportFactory for SpikeTransportFactory {
    async fn create_transport(
        &self,
    ) -> Result<(
        Arc<dyn Transport>,
        whatsapp_rust::async_channel::Receiver<TransportEvent>,
    )> {
        let (secure, host, port) = split_url(&self.url)?;
        let tcp = match &self.proxy {
            Some(proxy) => proxy.connect(&host, port).await?,
            None => TcpStream::connect((host.as_str(), port)).await?,
        };
        let stream = if secure {
            default_tls_connector().wrap(&host, tcp).await?
        } else {
            Connector::Plain.wrap(&host, tcp).await?
        };
        let (ws, _) = ClientBuilder::new()
            .uri(&self.url)?
            .add_header(ORIGIN, HeaderValue::from_static(WHATSAPP_WEB_ORIGIN))?
            .config(self.ws)
            .connect_on(stream)
            .await?;
        Ok(from_websocket(ws))
    }
}
