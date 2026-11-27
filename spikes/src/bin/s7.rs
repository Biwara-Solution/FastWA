#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use fastwa_spikes::transport::SpikeTransportFactory;
use fastwa_spikes::{
    Link, SEND_GAP, STORE_FILE, builder, data_dir, init_logging, open_store, own_chat,
    pair_number_if_needed, rss_kb, spawn_rss_sampler, track_link, verdict,
};
use tokio_websockets::Config;
use whatsapp_rust::prelude::{Event, EventKind};
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
use whatsapp_rust::waproto::whatsapp as wa;

const SMALL_BUFFER: usize = 16 * 1024;
const ACK_WAIT: Duration = Duration::from_secs(10);

type Acks = Arc<Mutex<HashMap<String, Option<String>>>>;

fn acked_clean(acks: &Acks, id: &str) -> bool {
    acks.lock()
        .is_ok_and(|acks| acks.get(id).is_some_and(Option::is_none))
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let (store, paired) = open_store(&data_dir()?.join(STORE_FILE)).await?;
    let number = pair_number_if_needed(paired)?;
    let link = Arc::new(Link::default());
    spawn_rss_sampler(Some(link.clone()));
    let acks = Acks::default();
    let seen_acks = acks.clone();
    let transport = SpikeTransportFactory {
        ws: Config::default()
            .frame_size(SMALL_BUFFER)
            .flush_threshold(SMALL_BUFFER),
        ..Default::default()
    };
    let bot = track_link(builder(store, number), link.clone())
        .with_transport_factory(transport)
        .on_event_for(&[EventKind::ServerAck], move |event, _client| {
            if let (Event::ServerAck(ack), Ok(mut acks)) = (&*event, seen_acks.lock()) {
                acks.insert(ack.id.clone(), ack.error.clone());
            }
            async {}
        })
        .build()
        .await?;
    let handle = bot.spawn();
    let client = handle.client();
    client.wait_for_connected(Duration::from_secs(120)).await?;
    let to = own_chat(&client)?;
    let small = client
        .send_message(to.clone(), wa::Message::text("fastwa spike s7 small"))
        .await?;
    tokio::time::sleep(SEND_GAP).await;
    let large = client
        .send_message(to, wa::Message::text("fastwa spike s7 large ".repeat(1000)))
        .await?;
    tokio::time::sleep(ACK_WAIT).await;
    let small_ok = acked_clean(&acks, &small.message_id);
    let large_ok = acked_clean(&acks, &large.message_id);
    let still_up = link.up_secs().is_some();
    let rss = rss_kb().unwrap_or(0);
    handle.shutdown().await;
    verdict(
        "s7",
        small_ok && large_ok && still_up,
        &format!(
            "websocket frame size and flush threshold {SMALL_BUFFER} bytes: small message acked={small_ok}, 22 KB message acked={large_ok}, link still up={still_up}, rss {rss} KB (per-session cost at 300 sessions is measured in the phase 4 soak, not here)"
        ),
    );
    Ok(())
}
