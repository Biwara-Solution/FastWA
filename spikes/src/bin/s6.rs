#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use fastwa_spikes::{builder, data_dir, init_logging, open_store, verdict};
use tokio::sync::Notify;
use whatsapp_rust::prelude::{Event, EventKind};

const CONNECT_WAIT: Duration = Duration::from_secs(120);

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let store_file = std::env::args()
        .nth(1)
        .context("usage: s6 <store file in the data dir>, the copy to restore")?;
    let window = Duration::from_secs(
        std::env::var("S6_WINDOW_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(300),
    );
    let expected: u64 = std::env::var("S6_EXPECT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let (store, paired) = open_store(&data_dir()?.join(&store_file)).await?;
    if !paired {
        bail!("{store_file} holds no paired session, copy a paired store file first");
    }
    println!("restored session found in the store file, no pairing needed");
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
    let measured = async {
        if tokio::time::timeout(CONNECT_WAIT, connected.notified())
            .await
            .is_ok()
        {
            tokio::time::sleep(window).await;
        }
    };
    tokio::select! {
        () = &mut handle => {}
        () = measured => handle.shutdown().await,
    }
    let received = received.load(Ordering::Relaxed);
    let undecryptable = undecryptable.load(Ordering::Relaxed);
    let logged_out = logged_out.load(Ordering::Relaxed);
    verdict(
        "s6",
        !logged_out && received >= expected,
        &format!(
            "restored {store_file}: logged out={logged_out}, decrypted={received} (need {expected}), undecryptable={undecryptable}"
        ),
    );
    Ok(())
}
