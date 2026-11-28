use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::Notify;
use whatsapp_rust::prelude::{Event, EventKind, SqliteStore};
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::{builder, own_chat};

const CONNECT_WAIT: Duration = Duration::from_secs(120);

pub struct Outcome {
    pub logged_out: bool,
    pub received: u64,
    pub undecryptable: u64,
    pub probe_sent: Option<bool>,
}

pub async fn listen(
    store: SqliteStore,
    window: Duration,
    probe_text: Option<&str>,
) -> Result<Outcome> {
    let received = Arc::new(AtomicU64::new(0));
    let undecryptable = Arc::new(AtomicU64::new(0));
    let logged_out = Arc::new(AtomicBool::new(false));
    let connected = Arc::new(Notify::new());
    let (seen_received, seen_undecryptable, seen_logged_out, seen_connected) = (
        received.clone(),
        undecryptable.clone(),
        logged_out.clone(),
        connected.clone(),
    );
    let bot = builder(store, None)
        .on_event_for(
            &[
                EventKind::Connected,
                EventKind::LoggedOut,
                EventKind::Messages,
                EventKind::UndecryptableMessage,
            ],
            move |event, _client| {
                match &*event {
                    Event::Connected(_) => seen_connected.notify_one(),
                    Event::LoggedOut(_) => seen_logged_out.store(true, Ordering::Relaxed),
                    Event::Messages(_) => {
                        let count = event.messages().count() as u64;
                        let total = seen_received.fetch_add(count, Ordering::Relaxed) + count;
                        println!("decrypted messages so far: {total}");
                    }
                    Event::UndecryptableMessage(_) => {
                        let total = seen_undecryptable.fetch_add(1, Ordering::Relaxed) + 1;
                        println!("undecryptable messages so far: {total}");
                    }
                    _ => {}
                }
                async {}
            },
        )
        .build()
        .await?;
    println!(
        "keep sending messages from the phone to your own chat for {} s after the connect",
        window.as_secs()
    );
    let mut handle = bot.spawn();
    let client = handle.client();
    let mut probe_sent = None;
    let measured = async {
        if tokio::time::timeout(CONNECT_WAIT, connected.notified())
            .await
            .is_ok()
        {
            if let Some(text) = probe_text {
                probe_sent = Some(match own_chat(&client) {
                    Ok(to) => client
                        .send_message(to, wa::Message::text(text))
                        .await
                        .is_ok(),
                    Err(_) => false,
                });
            }
            tokio::time::sleep(window).await;
        }
    };
    tokio::select! {
        () = &mut handle => {}
        () = measured => handle.shutdown().await,
    }
    Ok(Outcome {
        logged_out: logged_out.load(Ordering::Relaxed),
        received: received.load(Ordering::Relaxed),
        undecryptable: undecryptable.load(Ordering::Relaxed),
        probe_sent,
    })
}
