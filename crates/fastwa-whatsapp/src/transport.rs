use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use fastwa_core::port::ProtocolEvent;
use http::HeaderValue;
use http::header::ORIGIN;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_websockets::{ClientBuilder, Config};
use whatsapp_rust::anyhow;
use whatsapp_rust::transport::{
    Connector, Transport, TransportEvent, TransportFactory, default_tls_connector, from_websocket,
};
use whatsapp_rust::wacore::net::WHATSAPP_WEB_ORIGIN;

use crate::proxy::ProxyEndpoint;

pub const BUFFER_BYTES: usize = 16 * 1024;
pub const PROXY_UNREACHABLE: &str = "proxy_unreachable";

pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

#[async_trait]
pub trait Dialer: Send + Sync {
    async fn dial(&self, address: &str) -> io::Result<Box<dyn Duplex>>;
}

pub struct TcpDialer;

#[async_trait]
impl Dialer for TcpDialer {
    async fn dial(&self, address: &str) -> io::Result<Box<dyn Duplex>> {
        let stream = TcpStream::connect(address).await?;
        Ok(Box::new(stream))
    }
}

#[derive(Debug, thiserror::Error)]
enum UrlError {
    #[error("the websocket url is not valid")]
    Invalid,
}

fn split_url(url: &str) -> Result<(bool, String, u16), UrlError> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("wss://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("ws://") {
        (false, rest)
    } else {
        return Err(UrlError::Invalid);
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rsplit_once(':') {
        Some((host, port)) => Ok((
            secure,
            host.to_owned(),
            port.parse().map_err(|_| UrlError::Invalid)?,
        )),
        None => Ok((secure, authority.to_owned(), if secure { 443 } else { 80 })),
    }
}

pub struct SessionTransport {
    url: String,
    proxy: Option<ProxyEndpoint>,
    dialer: Arc<dyn Dialer>,
    events: mpsc::Sender<ProtocolEvent>,
}

impl SessionTransport {
    #[must_use]
    pub fn new(
        url: String,
        proxy: Option<ProxyEndpoint>,
        dialer: Arc<dyn Dialer>,
        events: mpsc::Sender<ProtocolEvent>,
    ) -> Self {
        Self {
            url,
            proxy,
            dialer,
            events,
        }
    }

    async fn open(&self, host: &str, port: u16) -> Result<Box<dyn Duplex>, anyhow::Error> {
        let Some(proxy) = &self.proxy else {
            return Ok(self.dialer.dial(&format!("{host}:{port}")).await?);
        };
        match proxy.connect(&*self.dialer, host, port).await {
            Ok(stream) => Ok(stream),
            Err(error) => {
                let _ = self.events.try_send(ProtocolEvent::Disconnected {
                    reason: PROXY_UNREACHABLE.to_owned(),
                });
                Err(error.into())
            }
        }
    }
}

#[async_trait]
impl TransportFactory for SessionTransport {
    async fn create_transport(
        &self,
    ) -> Result<
        (
            Arc<dyn Transport>,
            whatsapp_rust::async_channel::Receiver<TransportEvent>,
        ),
        anyhow::Error,
    > {
        let (secure, host, port) = split_url(&self.url)?;
        let tcp = self.open(&host, port).await?;
        let stream = if secure {
            default_tls_connector().wrap(&host, tcp).await?
        } else {
            Connector::Plain.wrap(&host, tcp).await?
        };
        let websocket = Config::default()
            .frame_size(BUFFER_BYTES)
            .flush_threshold(BUFFER_BYTES);
        let (socket, _) = ClientBuilder::new()
            .uri(&self.url)?
            .add_header(ORIGIN, HeaderValue::from_static(WHATSAPP_WEB_ORIGIN))?
            .config(websocket)
            .connect_on(stream)
            .await?;
        Ok(from_websocket(socket))
    }
}
