#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod backend;
mod chat;
mod events;
mod protocol;

pub use backend::SessionBackend;
pub use events::{ends_connection, map_event};
pub use protocol::WhatsappProtocol;
