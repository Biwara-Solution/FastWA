#![forbid(unsafe_code)]

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use fastwa_spikes::transport::{Proxy, SpikeTransportFactory};
use fastwa_spikes::{
    Link, STORE_FILE, builder, data_dir, init_logging, open_store, pair_number_if_needed, run,
    spawn_rss_sampler, track_link, verdict,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::transport::TransportFactory;

type Seen = Arc<Mutex<Vec<String>>>;

fn record(seen: &Seen, target: String) {
    if let Ok(mut seen) = seen.lock() {
        seen.push(target);
    }
}

async fn socks5_serve(tcp: &mut TcpStream, seen: &Seen) -> Result<()> {
    let mut head = [0u8; 2];
    tcp.read_exact(&mut head).await?;
    let mut methods = vec![0u8; usize::from(head[1])];
    tcp.read_exact(&mut methods).await?;
    tcp.write_all(&[5, 0]).await?;
    let mut request = [0u8; 4];
    tcp.read_exact(&mut request).await?;
    let target = match request[3] {
        3 => {
            let mut name = vec![0u8; usize::from(tcp.read_u8().await?)];
            tcp.read_exact(&mut name).await?;
            format!("name:{}", String::from_utf8_lossy(&name))
        }
        1 => {
            let mut ip = [0u8; 4];
            tcp.read_exact(&mut ip).await?;
            format!("ip:{}", Ipv4Addr::from(ip))
        }
        other => format!("address-type-{other}"),
    };
    let mut port = [0u8; 2];
    tcp.read_exact(&mut port).await?;
    record(seen, format!("{target}:{}", u16::from_be_bytes(port)));
    tcp.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    Ok(())
}

async fn http_serve(tcp: &mut TcpStream, seen: &Seen) -> Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(tcp.read_u8().await?);
    }
    let text = String::from_utf8_lossy(&head);
    let mut first = text.lines().next().unwrap_or_default().split_whitespace();
    let target = match (first.next(), first.next()) {
        (Some("CONNECT"), Some(authority)) => authority.to_owned(),
        (Some(method), _) => format!("not-connect:{method}"),
        _ => "unreadable".to_owned(),
    };
    record(seen, target);
    tcp.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    Ok(())
}

async fn stub(seen: Seen, socks: bool) -> Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let _ = if socks {
                    socks5_serve(&mut tcp, &seen).await
                } else {
                    http_serve(&mut tcp, &seen).await
                };
            });
        }
    });
    Ok(address)
}

fn ureq_agent(proxy: &Proxy) -> Result<ureq::Agent> {
    let proxy = ureq::Proxy::new(&proxy.url_for_ureq())?;
    Ok(ureq::Agent::config_builder()
        .proxy(Some(proxy))
        .build()
        .into())
}

async fn selftest() -> Result<()> {
    let (socks_seen, http_seen) = (Seen::default(), Seen::default());
    let socks = Proxy::Socks5(stub(socks_seen.clone(), true).await?);
    let http = Proxy::HttpConnect(stub(http_seen.clone(), false).await?);
    for proxy in [socks.clone(), http.clone()] {
        let factory = SpikeTransportFactory {
            proxy: Some(proxy),
            ..Default::default()
        };
        let _ = factory.create_transport().await.is_err();
    }
    for proxy in [socks, http] {
        let agent = ureq_agent(&proxy)?;
        tokio::task::spawn_blocking(move || {
            agent.get("https://media.invalid/ping").call().is_err()
        })
        .await?;
    }
    let socks_seen = socks_seen
        .lock()
        .map(|seen| seen.clone())
        .unwrap_or_default();
    let http_seen = http_seen
        .lock()
        .map(|seen| seen.clone())
        .unwrap_or_default();
    let want_socks = ["name:web.whatsapp.com:443", "name:media.invalid:443"];
    let want_http = ["web.whatsapp.com:443", "media.invalid:443"];
    verdict(
        "s5",
        socks_seen == want_socks && http_seen == want_http,
        &format!(
            "hosts named to the proxies, never resolved locally (a .invalid name cannot resolve): socks5 saw {socks_seen:?}, http saw {http_seen:?}"
        ),
    );
    Ok(())
}

async fn live(args: &[String]) -> Result<()> {
    let proxy = Proxy::parse(
        args.first()
            .context("usage: s5 live <socks5://host:port or http://host:port> [store-file]")?,
    )?;
    let store_file = args.get(1).map_or(STORE_FILE, String::as_str);
    let (store, paired) = open_store(&data_dir()?.join(store_file)).await?;
    let number = pair_number_if_needed(paired)?;
    let http_client = UreqHttpClient::with_agent(ureq_agent(&proxy)?);
    let link = Arc::new(Link::default());
    spawn_rss_sampler(Some(link.clone()));
    let bot = track_link(builder(store, number), link)
        .with_transport_factory(SpikeTransportFactory {
            proxy: Some(proxy),
            ..Default::default()
        })
        .with_http_client(http_client)
        .build()
        .await?;
    println!(
        "the session reaches WhatsApp through the proxy only; capture DNS on the host (tcpdump -ni any port 53) and expect no WhatsApp name"
    );
    run(bot, None).await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("selftest") => selftest().await,
        Some("live") => live(&args[1..]).await,
        _ => bail!("usage: s5 selftest | s5 live <proxy-url> [store-file]"),
    }
}
