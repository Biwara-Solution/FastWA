use std::io;
use std::net::SocketAddr;

use async_trait::async_trait;
use fastwa_whatsapp::{Dialer, Duplex};
use tokio::net::{TcpStream, lookup_host};

use crate::config::WebhookAllow;

pub struct CheckedDialer {
    allow: WebhookAllow,
}

impl CheckedDialer {
    #[must_use]
    pub fn new(allow: WebhookAllow) -> Self {
        Self { allow }
    }
}

#[async_trait]
impl Dialer for CheckedDialer {
    async fn dial(&self, address: &str) -> io::Result<Box<dyn Duplex>> {
        let permitted: Vec<SocketAddr> = lookup_host(address)
            .await?
            .filter(|found| self.allow.permits_address(*found))
            .collect();
        if permitted.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "every address of the host is refused",
            ));
        }
        let stream = TcpStream::connect(permitted.as_slice()).await?;
        Ok(Box::new(stream))
    }
}
