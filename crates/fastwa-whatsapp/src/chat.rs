use fastwa_core::domain::ChatId;
use whatsapp_rust::{Jid, Server};

pub fn chat_id(jid: &Jid) -> Option<ChatId> {
    let server = match jid.server {
        Server::Pn | Server::Legacy => "c.us",
        Server::Lid => "lid",
        Server::Group => "g.us",
        Server::Broadcast => "broadcast",
        Server::Newsletter => "newsletter",
        _ => return None,
    };
    ChatId::try_from(format!("{}@{server}", jid.user)).ok()
}

pub fn jid(chat: &ChatId) -> Jid {
    let (user, server) = chat.as_str().split_once('@').unwrap_or((chat.as_str(), ""));
    match server {
        "lid" => Jid::lid(user),
        "g.us" => Jid::group(user),
        "newsletter" => Jid::newsletter(user),
        "broadcast" => Jid::new(user, Server::Broadcast),
        _ => Jid::pn(user),
    }
}
