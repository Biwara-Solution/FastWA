#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod backend;
mod chat;
mod events;
mod inbound;
mod media;
mod protocol;
mod proxy;
mod transport;

pub use backend::SessionBackend;
pub use events::{ends_connection, identity, map_event};
pub use inbound::{Inbound, InboundError, InboundHook, commit_inbound};
pub use media::{SpoolSource, message_for, stage_encrypted};
pub use protocol::WhatsappProtocol;
pub use proxy::{ProxyEndpoint, ProxyError};
pub use transport::{BUFFER_BYTES, Dialer, Duplex, PROXY_UNREACHABLE, SessionTransport, TcpDialer};
