#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod backend;
mod chat;
mod content;
mod events;
mod groups;
mod inbound;
mod media;
mod protocol;
mod proxy;
mod transport;

pub use backend::SessionBackend;
pub use events::{ends_connection, identity, map_event};
pub use inbound::{
    CONCURRENT_DOWNLOADS, DownloadSlots, Inbound, InboundError, InboundHook, SESSION_DOWNLOADS,
    commit_inbound, commit_inbound_with,
};
pub use media::{
    ClientDownloader, SpoolSource, SpoolWriter, download_to_spool, message_for, stage_encrypted,
    video_options, voice_options,
};
pub use protocol::{CALL_DEADLINE, UPLOAD_DEADLINE, WhatsappProtocol, failure, within};
pub use proxy::{ProxyEndpoint, ProxyError};
pub use transport::{BUFFER_BYTES, Dialer, Duplex, SessionTransport, TcpDialer};
