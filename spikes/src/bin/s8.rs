#![forbid(unsafe_code)]

use std::time::Duration;

use anyhow::Result;
use fastwa_spikes::{
    SEND_GAP, STORE_FILE, builder, data_dir, init_logging, open_store, own_chat,
    pair_number_if_needed, verdict,
};
use whatsapp_rust::SendOptions;
use whatsapp_rust::wacore::proto_helpers::MessageBuilderExt;
use whatsapp_rust::waproto::whatsapp as wa;

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let (store, paired) = open_store(&data_dir()?.join(STORE_FILE)).await?;
    let number = pair_number_if_needed(paired)?;
    let handle = builder(store, number).build().await?.spawn();
    let client = handle.client();
    client.wait_for_connected(Duration::from_secs(120)).await?;
    let to = own_chat(&client)?;
    let id = client.generate_message_id();
    let text = format!("fastwa spike s8 {id}");
    let options = SendOptions::default().with_message_id(id.clone());
    let first = client
        .send_message_with_options(to.clone(), wa::Message::text(text.clone()), options.clone())
        .await;
    println!("first send under id {id}: ok={}", first.is_ok());
    tokio::time::sleep(SEND_GAP).await;
    let second = client
        .send_message_with_options(to, wa::Message::text(text), options)
        .await;
    println!("second send under id {id}: ok={}", second.is_ok());
    tokio::time::sleep(Duration::from_secs(10)).await;
    handle.shutdown().await;
    verdict(
        "s8",
        first.is_ok() && second.is_ok(),
        &format!(
            "server side only: first accepted={}, second accepted={}, shared id {id}",
            first.is_ok(),
            second.is_ok()
        ),
    );
    println!(
        "PHONE CHECK s8: open your own chat. Pass if the text 'fastwa spike s8 {id}' appears once, fail if it appears twice. Record the result in docs/spikes.md."
    );
    Ok(())
}
