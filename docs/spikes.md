# Phase 0 spikes

Nine throwaway programs test the assumptions in the "Risks and phase-0 spikes" table of
[design.md](design.md). The code lives in `spikes/`, a Cargo workspace of its own that is not a member of
the root workspace and is never shipped. Each program prints one `PASS` or `FAIL` line with what it
measured. Some spikes cannot be decided by a program (a phone has to be looked at); those print a
`PHONE CHECK` line.

Every result below is `pending` until someone runs the programs against the test number. The "Code
reading" notes come from the whatsapp-rust 0.7.0 source (crates `whatsapp-rust`, `wacore`,
`whatsapp-rust-tokio-transport`, `whatsapp-rust-ureq-http-client`, `whatsapp-rust-sqlite-storage`,
`tokio-websockets` 0.13.3) and say what the code already settles. Where the code shows an assumption
fails, the note says so and names the design's fallback.

## Summary

| Spike | Code reading | Offline check | Live result |
| --- | --- | --- | --- |
| S1 receipt after handler | pass: `InboundDurabilityHook` does exactly this | none | pass on `fastwa1`, crash drill |
| S2 history sync off | pass: `skip_history_sync()` acks without downloading | none | pass, 21 MB peak, 0 chunks |
| S3 own storage backend | pass: five traits, 82 async methods, no SQLite needed | compiles | pending |
| S4 streamed media | pass: `upload_stream` and `download_to_writer` exist | compiles | pending |
| S5 proxy per session | fail for the bundled transport; fallback (custom transport) built | `s5 selftest` passes | pending |
| S6 restore from snapshot | open: Signal state rolls back, see the note | compiles | pending |
| S7 small buffers | fail as worded (no setting on the bundled transport); fallback built | compiles | pending |
| S8 same-id resend | open: the library allows it, the phone decides | compiles | pending |
| S9 session export | partial: device and prekeys export, sessions cannot through the trait | `s9 selftest` passes | pending |

## Build and run

The programs need Linux or WSL: the RSS readings come from `/proc/self/status`. The toolchain is the one
in `rust-toolchain.toml` (1.99.1). The library's default `simd` feature needs nightly, so the spikes turn
default features off and enable `sqlite-storage`, `tokio-native`, `tokio-transport`, `ureq-client` and
`signal`. The root workspace must do the same.

```
cd spikes
cargo build --release
cargo clippy --all-targets -- -D warnings
```

| Variable | Meaning |
| --- | --- |
| `FASTWA_TEST_NUMBER` | the test number with country code, digits only. Read only to request a pair code. Never printed or logged. |
| `SPIKE_DATA` | directory for store files, default `./data`. It is git-ignored. It holds private keys. |
| `RUST_LOG` | default `warn`. `info` and `debug` make the library log identifiers; do not paste those logs anywhere. |

All programs share one paired store, `$SPIKE_DATA/wa.db`, so the number is paired once. Exceptions are
named in the spike. Stop a program before starting the next one: two processes on one store file are two
sessions on one device and WhatsApp closes one of them.

### Pair the test number

```
cd spikes
FASTWA_TEST_NUMBER=<digits> SPIKE_DATA=./data cargo run --release --bin harness
```

The harness prints `PAIR CODE XXXXXXXX`. On the phone: Linked devices, Link a device, Link with phone
number instead, type the code. The harness then stays connected, prints `rss_kb=... peak_kb=... link=...`
every 10 seconds, and prints `PASS harness: connected for 10 minutes without a drop` once. It sends
nothing. QR pairing is not offered: it needs a QR renderer, which is a new dependency, and a pair code is
what the operator types anyway.

### Ban safety

- No program sends to anyone except the paired account's own chat.
- At most a handful of plain-text messages per spike, at least 30 seconds apart, no links.
- S4 uploads a 25 MB blob to WhatsApp's CDN but sends no message with it.
- Run each live spike once, read the result, and stop. Do not loop them.
- The first run of a new linked device is the riskiest. Use the test number only.

## The library's mock server

whatsapp-rust's end-to-end tests run against a mock WhatsApp server called bartender. It is not usable
here.

- It is the image `ghcr.io/whiskeysockets-devtools/bartender`, pinned by digest in the crate's
  `.github/bartender-image.txt` (`sha256:9f3a49dd9f944414fbda50571bba5f66f2ab6fdc48001e6803d4c09a1042c78e`
  in 0.7.0).
- The image is private. The library's own workflow pulls it with a secret (`BARTENDER_GHCR_TOKEN`) and
  skips fork pull requests for that reason. The server's source is not in the crate.
- The e2e crate (`tests/e2e`, with `TestClient`) is not in the published package either.
- It listens on 8080 over TLS with an unsigned certificate chain. Using it needs
  `danger-skip-tls-verify` and `danger-skip-cert-chain-verify`, both banned in `deny.toml`. The published `examples/benchmark.rs` shows the wiring:
  `WHATSAPP_WS_URL` or `MOCK_SERVER_URL=wss://127.0.0.1:8080/ws/chat`, pairing by posting the QR text to
  `/admin/mock-phone/scan-qr`, and `CHATSTATE_TTL_SECS=3` on the server.

Consequence for the plan: "use the library's mock server" is not available. Tests use the fake
`Protocol` in `tests/support`, as `CLAUDE.md` already says. S5 is checked against local stub proxies
instead (`s5 selftest`).

## S1 receipt after handler

Assumption: the library lets the event handler finish before it sends the delivery receipt.

**Run**

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s1
```

When it prints `send one message from the phone to your own chat`, send one. The program prints
`first delivery of <id>: aborting inside the handler` and kills itself with `abort()` before committing.
Run the same command again. Within a minute it should print
`PASS s1: message <id> was delivered again after the process died inside the handler`. After 120 seconds
without a redelivery it prints `FAIL s1: ...`. `S1_MANUAL_KILL=1` keeps the process alive for 60 seconds
inside the handler instead, so it can be killed from outside. State is in `s1-started.txt` and
`s1-committed.txt` in the data directory (message ids only). Delete both to start over.

**Look for** `PASS s1`. A `FAIL` means the server did not resend, which would invalidate the hook path.

**Code reading: pass, with a different mechanism than the design assumes.** The default is the opposite
of the assumption: the client acks as soon as a message is decrypted, before any handler runs. The
library offers an opt-in for the guarantee the design needs:

- `BotBuilder::with_inbound_durability_hook` (`src/bot.rs`) takes an `InboundDurabilityHook`
  (`src/types/durability_hook.rs`, `on_messages(&self, client, batch)`).
- `Client` commit path (`src/message/commit_batch.rs`, the block that calls
  `backend.store_pending_inbound_batch`): the decrypted batch is first written to the store, then the hook
  runs, and the ack is sent only when the hook returns `Ok`. On `Err` or a crash the message stays in the
  server's offline queue and is redelivered on the next connect, replayed from the buffered copy.
- `examples/durability_hook.rs` is a working reference.

What the design must absorb:

- It is at-least-once. The hook must be idempotent on `(chat, sender, id)`, not on `id` alone. The spike
  keys on `id` only, which is enough for one self-chat.
- The store must implement the `ProtocolStore` pending-inbound methods
  (`store_pending_inbound`, `get_pending_inbound`, `delete_pending_inbound` and the batch forms). Their
  defaults return an error ("fail closed"), so a store without them never acks. This ties S1 to S3.
- The hook runs inside the receive pipeline, so a slow hook slows inbound processing, and a hook that
  waits on a reply to a sender in the same batch can deadlock on the per-sender Signal lock. The outbox
  write must be a plain insert, with replies spawned.
- Newsletter messages and PDO placeholder recoveries bypass the hook.

The design's S1 row should name `InboundDurabilityHook` as the answer; its fallback (an outbox write from a
store hook) is not needed unless the live run fails.

**Live result: pass, 2026-11-28.** The `s1` spike lost its linked device before a message arrived, so the check ran on the real worker instead: `fastwa1` on node B, one session on the test number, webhook to a receiver on the same bridge network. Ten `docker kill -s KILL` rounds about 30 seconds apart while the phone sent messages to its own chat: 66 messages reached the webhook with 66 distinct message ids and no duplicate, and the outbox and dead letters were at 0 afterwards. After every kill the worker came back sealed, was unsealed over SSH and reported `WORKING` within 2 seconds. The phone did not count its messages, so "nothing lost" rests on the receiver count and an empty outbox, not on a sender tally.

## S2 history sync off

Assumption: history sync can be turned off or dropped without holding it in memory.

**Run** (twice, each on a fresh pairing; unlink the previous device on the phone between runs)

```
cd spikes
FASTWA_TEST_NUMBER=<digits> SPIKE_DATA=./data cargo run --release --bin s2 -- default
FASTWA_TEST_NUMBER=<digits> SPIKE_DATA=./data cargo run --release --bin s2 -- skip
```

Pair with the code when it appears. The program measures from process start until `S2_WINDOW_SECS`
(default 300) after the first `Connected` event, then prints
`PASS|FAIL s2: mode=... peak rss N MB (limit 30 MB) ..., K history chunks, X bytes compressed, Y bytes inflated`.
The `default` run is the baseline: it shows how large the history is and how much memory the library
spends on it. The `skip` run is the one that has to pass. Use an account with years of chats; a young
account proves nothing.

**Look for** `skip` under 30 MB while `default` is clearly higher, and the chunk counts in the `default`
line (the size of what `skip` avoided).

**Code reading: pass.**

- `BotBuilder::skip_history_sync()` (`src/bot.rs`) sets a flag that `Client::handle_history_sync`
  (`src/history_sync.rs`) checks first: it sends the protocol receipt so the phone stops resending, and
  returns. Nothing is downloaded or parsed.
- Without it, `process_history_sync_task_tracked` downloads the whole blob into a `Vec` (`self.download`),
  keeps the compressed bytes, and dispatches `Event::HistorySync(LazyHistorySync)`, which holds the
  compressed payload until every handler drops it. That is the "held in memory" the assumption fears.
- The default device properties already ask for a recent-only sync (`require_full_sync: false` in
  `DEVICE_PROPS`, `wacore/src/store/device.rs`), so even the default is smaller than a full sync.

Cost of skipping, unverified: the same function also extracts the push name, `tctoken` backfill and
`nct_salt` from history. After `skip`, check that the push name is set and that a first send to a
number never contacted before still works. The NCT salt also arrives through app state sync.

**Live result: pass, 2026-11-28.** `s2 skip` on node B: peak RSS 21 MB (limit 30 MB) in the 300 seconds after the first connect, 0 history chunks, 0 bytes downloaded.

## S3 own storage backend

Assumption: the storage backend trait allows our own encrypted SQLite store.

**Run**

```
cd spikes
FASTWA_TEST_NUMBER=<digits> SPIKE_DATA=./data cargo run --release --bin s3
```

The program builds the bot on `Counted<InMemoryBackend>`, a wrapper written in the spike that implements
all five store traits, pairs a new linked device into memory (pair code again), waits for `Connected`,
sends one plain-text message to the own chat, and prints
`PASS|FAIL s3: ..., device saves=N, signal writes=M, s3 files in the data dir=0, calls by method={...}`.
Unlink the device on the phone afterwards: the keys die with the process.

**Look for** `PASS s3` with nonzero device saves and signal writes, which shows the library did its
persistence through our type, and no `s3*` file in the data directory.

**Code reading: pass, with work attached.**

- `Backend` (`wacore/src/store/traits.rs`) is blanket-implemented for any type that implements
  `SignalStore`, `AppSyncStore`, `ProtocolStore`, `MsgSecretStore` and `DeviceStore`. `Bot::builder().with_backend`
  takes `impl Backend`, `with_backend_arc` takes `Arc<dyn Backend>`. No SQLite type appears anywhere in the
  bound. `wacore::store::InMemoryBackend` is the reference implementation.
- The five traits hold 82 async methods in total. Methods with a default can be skipped, but several
  defaults fail closed (the pending-inbound methods, see S1) or fall back to row-by-row calls (the `*_batch`
  methods). `spikes/src/bin/s3.rs` delegates all 82 through one macro; the signatures were extracted from
  the source, so the list is the exact surface.
- Values are opaque blobs keyed by strings (`&[u8]` and `Bytes` records, address strings), so
  AES-256-GCM per value, as the design plans, fits the shape.
- A store is not just storage. `agent_docs/signal_durability.md` in the crate sets rules a store must
  keep: a session or sender-key write that raises a reservation must be durable before the ciphertext
  is sent, and a store that bypasses `SignalStoreCache` must use the incarnation-aware record format.
  The bundled `SqliteStore` is the reference for both.
- Cheaper fallback in the library itself: `SqliteStoreConfig::with_connection_init` runs a hook on every
  connection, documented for `PRAGMA key` (SQLCipher). That needs a SQLCipher build of `libsqlite3-sys`
  (the library uses diesel, not rusqlite). Cargo allows one `libsqlite3-sys` per build, so using it next to
  a rusqlite-based `fastwa-store` would collide. With `default-features = false` and no `sqlite-storage`
  feature, whatsapp-rust links no SQLite, so the own-store path has no such conflict.

Decision input for Gate 0: the own-store path is feasible and matches the layering rule, at the price of
re-implementing 82 methods and the durability rules above. The fallback is smaller code but conflicts with
"only `fastwa-store` imports rusqlite".

**Live result: pending**

## S4 streamed media

Assumption: media upload and download accept a stream or file, not a whole `Vec<u8>`.

**Run**

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s4
```

After connecting and settling for 10 seconds the program writes a 25 MB file, encrypts it to a second file
with `encrypt_media_streaming`, uploads it with `Client::upload_stream`, downloads it back with
`Client::download_to_writer` into a third file, compares the bytes, deletes all three, and prints
`PASS|FAIL s4: 25 MB file: upload added N KB rss, download added M KB rss (limit 8192 KB each), round trip identical=true`.
No message is sent. Peak RSS is sampled every 20 ms during each phase and compared with the RSS before it.

**Look for** both growth figures under 8192 KB and `identical=true`.

**Code reading: pass.**

- Upload: `wacore::upload::encrypt_media_streaming(reader, writer, MediaType)` encrypts in 8 KB blocks.
  `Client::upload_stream(source, info, media_type)` (`src/upload.rs`) takes any `UploadSource`
  (`len()` and `reader_from(offset)`), reads it on a blocking thread, and hands the reader to
  `HttpClient::execute_upload` with an explicit content length. `UreqHttpClient` supports it
  (`supports_upload_streaming`). The source doc comment gives a file-backed example.
- Download: `Client::download_to_writer(downloadable, writer)` (`src/download.rs`) streams, decrypts and
  writes in one blocking task; the library states about 40 KB regardless of size. The writer must be a
  `DownloadWriter` (`Write + Seek + truncate`), implemented for `std::fs::File` and
  `Cursor<Vec<u8>>`.
- `Client::upload(Vec<u8>)` and `Client::download() -> Vec<u8>` buffer the whole file; FastWA must not use
  them for large media.

What the design must absorb: both directions need a file. The ciphertext is staged on disk before upload
(it is ciphertext, but it needs 25 MB of scratch space per concurrent upload). The decrypted download lands
in a seekable file, so it cannot be piped straight into an HTTP response; on the worker that file belongs on
the in-memory scratch directory the design already plans for ffmpeg (R2).

**Live result: pending**

## S5 proxy per session

Assumption: the transport can go through a SOCKS5 or HTTP proxy chosen per session, with DNS resolved by
the proxy.

**Run**

Without WhatsApp, to test the code path:

```
cd spikes
cargo run --release --bin s5 -- selftest
```

It starts a SOCKS5 stub and an HTTP CONNECT stub on 127.0.0.1, points the custom transport and a ureq
agent at each, and records what the stubs are asked to connect to. Expected line:

```
PASS s5: hosts named to the proxies, never resolved locally (a .invalid name cannot resolve): socks5 saw ["name:web.whatsapp.com:443", "name:media.invalid:443"], http saw ["web.whatsapp.com:443", "media.invalid:443"]
```

Live, two sessions through two proxies (two terminals, two stores, so pair the second store once with the
code):

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s5 -- live socks5://<host1>:<port> wa.db
FASTWA_TEST_NUMBER=<digits> SPIKE_DATA=./data cargo run --release --bin s5 -- live http://<host2>:<port> wa2.db
```

On the host, in a third terminal, `sudo tcpdump -ni any port 53`. Credentials in the proxy URL are not
supported. The program prints `connected` and then RSS lines; it cannot verify DNS by itself.

**Look for** `PASS s5` from the selftest; live, both sessions connected, each proxy's log showing a CONNECT to
`web.whatsapp.com:443`, and no query for a WhatsApp name in the capture. Note that the host still resolves
the proxy's own name if the URL has one.

**Code reading: fail for the bundled transport; the fallback works.**

- `TokioWebSocketTransportFactory` (`whatsapp-rust-tokio-transport/src/lib.rs`) has `with_url`,
  `with_origin`, `without_origin` and `with_connector` (TLS only). It connects with
  `tokio_websockets::ClientBuilder::connect()`, which resolves with the `Gai` resolver (the blocking
  `getaddrinfo` call, so system DNS) and opens `TcpStream::connect` itself. There is no proxy setting, and a
  per-session proxy is impossible through it. Its own doc says: for proxy support, implement
  `TransportFactory` and use `from_websocket`.
- The design's fallback is therefore needed, and it is small. `spikes/src/transport.rs` is a
  `TransportFactory` that dials the proxy, does the SOCKS5 handshake with the host as a name
  (address type 3, so the proxy resolves) or an HTTP `CONNECT host:port`, wraps the stream with the library's
  `default_tls_connector()`, upgrades with `ClientBuilder::connect_on`, and returns `from_websocket(ws)`.
  About 160 lines.
- HTTP traffic (version fetch, media connection, uploads, downloads) goes through the `HttpClient`.
  `UreqHttpClient::with_agent(agent)` accepts an agent with a proxy. ureq's `socks5h://` resolves at the
  proxy; plain `socks5://` resolves locally. ureq needs its `socks-proxy` feature, which the library does not
  enable; the spikes add it.
- A search of `whatsapp-rust/src` for `TcpStream::connect`, `to_socket_addrs`, `lookup_host` and
  `getaddrinfo` finds none, so the transport factory and the HTTP client are the only network exits.

The "dead proxy never falls back to a direct connection" rule (R8) holds by construction: the factory has no
direct path when a proxy is set.

**Live result: pending**

## S6 restore from snapshot

Assumption: a session restored from an hour-old snapshot reconnects and recovers messages through retry
receipts.

**Run**

1. Pair with the harness, then stop it: `cargo run --release --bin harness`.
2. Copy the store: `cp data/wa.db data/snap.db` (and `wa.db-wal`, `wa.db-shm` to `snap.db-wal`, `snap.db-shm`
   if they exist). The process must be stopped.
3. Wait an hour. Meanwhile run the harness or S8 on `wa.db` a few times and exchange a few messages with the
   own chat, so the live state moves past the snapshot. Stop it.
4. With nothing running, send three messages from the phone to the own chat.
5. Restore: `SPIKE_DATA=./data S6_EXPECT=3 cargo run --release --bin s6 -- snap.db`.

While it runs, send one more message from the phone. The program sends one probe to the own chat after the
connect, listens for `S6_WINDOW_SECS` (default 300), and prints
`PASS|FAIL s6: restored snap.db: logged out=..., decrypted=N (need 3), undecryptable=M, probe sent=...`
followed by a `PHONE CHECK` line.

**Look for** no logout, `decrypted` at least the expected count (messages may first show as
`undecryptable` and arrive after a retry), and the probe text showing once on the phone.

After this spike, `wa.db` and `snap.db` are both unreliable: the server holds the state of whichever ran last.
Pair again before the next spike.

**Code reading: open, with a risk the design should know.**

- The mechanism exists: undecryptable messages are dispatched as `Event::UndecryptableMessage` and answered
  with retry receipts (`src/retry.rs`, `src/receipt.rs`); the sender re-encrypts. Persisted device state
  includes the login counter, cached server certificate chain and edge routing info, so a restored device
  logs in like a normal restart.
- A restore rolls the Signal state back. `agent_docs/signal_durability.md` says an outbound message key and
  IV must never reach the wire twice, and handles a crash by fast-forwarding a new process to the stored
  reservation ("any counter below it may already have been published"). That holds for a crash, where the
  stored reservation is at most one batch (64) behind. After an hour-old restore, the stored reservation can be
  far behind the counters already published, so the restored session can reuse message keys that peers have
  consumed. Peers then see duplicates and fail to decrypt until the session is rebuilt. Receiving after a
  restore probably works; sending after a restore is the part to watch, which is why the program sends a probe.
- Prekeys uploaded since the snapshot are missing locally, so messages that used them fail to decrypt and
  rely on the retry path.

If the probe fails, the design's fallback stands: shorten the backup interval and treat restore as a last
resort, and add that a restored session must re-establish sessions before sending.

**Live result: pending**

## S7 small buffers

Assumption: WebSocket and TLS buffer sizes can be set through the transport.

**Run**

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s7
```

The program connects with the custom transport set to a 16 KB WebSocket frame size and flush threshold,
sends a short message and, 30 seconds later, a 22 KB message (so at least one outbound message needs two
frames), waits for the server acks, and prints
`PASS|FAIL s7: websocket frame size and flush threshold 16384 bytes: small message acked=true, 22 KB message acked=true, link still up=true, rss N KB`.

**Look for** both acks and no disconnect. The per-session RSS at 300 sessions is not measured here; that
needs the phase 4 soak, or a harness that opens many sessions, which a single test number cannot do safely.

**Code reading: fail as worded, the fallback works, and the premise is smaller than assumed.**

- The bundled factory exposes no buffer setting (see S5 for its methods). It builds
  `tokio_websockets::ClientBuilder` without `.config()` or `.limits()`, so the library defaults apply:
  `Config` frame size 4 MiB (this only splits outgoing messages), flush threshold 8 KiB, `Limits` 64 MiB.
- tokio-websockets and rustls have no fixed read buffer to size; both grow on demand. The "per-session
  footprint" the transport reports (`transport_resource_estimate`: 16 KiB read, 16 KiB write, 32 KiB TLS) is
  a table of constants, not a measurement.
- The ureq client the library uses for media already runs with 16 KiB input and output buffers
  (`INPUT_BUFFER_BYTES`, `OUTPUT_BUFFER_BYTES` in `whatsapp-rust-ureq-http-client`).
- `tokio_websockets::Config::frame_size` and `flush_threshold` are real settings, reachable by writing our own
  `TransportFactory` (the one from S5, which takes a `Config`). So the design's fallback ("a custom transport
  with our own config") applies, and the same factory serves S5 and S7. Whether 16 KB is accepted by the
  server is the live question; frame splitting is standard WebSocket and the library reassembles.

Expectation to set: little memory is saved by this knob, because there are no big fixed buffers to shrink.
The per-session cost is mostly the Signal caches and the SQLite page cache; `Client::resource_report()` and
`memory_report()` give the library's own accounting and should be used in the soak.

**Live result: pending**

## S8 same-id resend

Assumption: a message resent under the same id is shown once by the recipient.

**Run**

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s8
```

The program generates an id, sends `fastwa spike s8 <id>` to the own chat with that id, waits 30 seconds,
sends the same text under the same id again, and prints `PASS|FAIL s8: server side only: first
accepted=..., second accepted=..., shared id <id>` and a `PHONE CHECK` line. The `PASS` covers only whether
the library and server accepted both sends.

**Look for** the phone: open the own chat. The text must appear once. Twice means the resend is not safe
and the design's fallback applies. Record it here.

**Code reading: open.** `SendOptions::with_message_id` (`src/send/mod.rs`) is documented for "resending a
failed message with the same ID or idempotency". The library treats the supplied id as an ordinary send:
the message is encrypted again with the next message key and goes out under the old stanza id, and the
sent-message cache entry for that id is overwritten with the same content. An empty id is rejected. Nothing
in the library deduplicates; whether the recipient or the server does is a property of WhatsApp and only the
phone can show it. Resending to a recipient whose first copy did arrive also spends a second message key,
which is harmless on its own.

If it fails, the design's fallback is already specified: no automatic resend, a `pending` row turns
`unknown` at restart, and Wavely's operator retry decides.

**Live result: pending**

## S9 session export

Assumption: one session's keys exported from a worker work on another without a new QR scan.

**Run**

Offline check of the export and import code (no WhatsApp):

```
cd spikes
cargo run --release --bin s9 -- selftest
```

Expected: `PASS s9 selftest: export, import and export again give identical bytes: 1 prekeys, 1 signed prekeys, 1 app state keys`.

Live:

```
cd spikes
SPIKE_DATA=./data cargo run --release --bin s9 -- export wa.db moved.json
```

Make sure no process is using `wa.db` (the harness must be stopped), then:

```
SPIKE_DATA=./data cargo run --release --bin s9 -- import moved.json moved.db
SPIKE_DATA=./data cargo run --release --bin s9 -- run moved.db
```

While `run` listens (default `S9_WINDOW_SECS` 120) send one message from the phone to the own chat. It sends
one probe text after connecting and prints
`PASS|FAIL s9: moved.db without a new pairing: logged out=..., probe sent=Some(true), decrypted=N, undecryptable=M`.
Delete `moved.json` afterwards; it holds private keys. Do not start `wa.db` again: the server now treats
`moved.db` as the live copy.

**Look for** the connect without a pair code, a successful probe send, and at least one decrypted message.

**Code reading: partial.**

- `wacore::store::Device` derives `Serialize` and `Deserialize` (identity key, noise key, signed prekey,
  registration id, ADV secret, account identity, JIDs, counters). `s9 export` writes it as JSON.
- One-time prekeys: `get_max_prekey_id` plus `load_prekeys_batch` over `1..=max` enumerates them. Signed
  prekeys: `load_all_signed_prekeys`. App state keys: only the newest, through `get_latest_sync_key_id`.
- `SignalStore` has no list-all method. Through the trait, sessions, identities and sender keys cannot be
  exported, and app state hash versions and MACs are not exported either. The moved session starts with no
  Signal sessions and rebuilds them: inbound messages arrive as prekey messages or trigger retry receipts, and
  the first outbound message to each contact fetches a fresh prekey bundle. This is the recovery S6 relies on,
  without S6's rolled-back chain, because the moved session has no old chain to reuse.
- With our own `fastwa-store` the schema is ours, so a full export (sessions, identities, sender keys, app
  state) is a table dump. The spike's reduced export is the floor, not the plan.
- Two processes on the same keys are two sessions of one device; the second connect replaces the first
  (`Event::StreamReplaced`). The design's "old worker deletes the keys only after the new one confirms"
  rule matters.

**Live result: pending**

## Findings that change the design or plan

These come from the code reading and are for Gate 0 (task 0.12) to apply once the live results are in.

- The root manifest must set `default-features = false` on `whatsapp-rust`: the default `simd` feature needs
  nightly and fails to build on 1.99.1 stable. The spikes build with the feature set listed above.
- S1 is solved by `InboundDurabilityHook`, and it makes the pending-inbound store methods a hard
  requirement of any store we write (S3).
- S5 and S7 need the same custom `TransportFactory`; `spikes/src/transport.rs` is the starting point for the
  `fastwa-whatsapp` version. The bundled transport cannot serve per-session proxies.
- S4 needs scratch files in both directions: one ciphertext file per active upload and one plaintext file per
  active download. Size the in-memory scratch directory for the number of concurrent transfers.
- The library's mock server is private and unavailable.
