# Open work

- `tests/support/fakes.rs`: `WebhookSink` records bodies in memory and does not serve HTTP. Task 1.16
  replaces it with an in-process HTTP server that also records headers and can answer with a chosen
  status.
- `fastwa-store` keys: Argon2 parameters are the crate defaults and are not stored per key. Raising
  them needs a `params` column and a rehash on the next successful verify.
- `fastwa-store` keys: `verify_api_key` runs Argon2 on every call. Task 1.11 must cache verified keys
  for a short time so a request does not cost a hash.
- `fastwa-store` reads: one read connection behind a mutex, used from async code. Replace it with a
  small pool or `spawn_blocking` if read concurrency shows up in the soak test.
- `fastwa-store` keys: an empty session list on a key is stored as given. Task 2.10 decides whether
  empty means every session or none.

- `fastwa-core::sessions::Sessions::run` reads protocol events for the lifecycle only. QR values,
  pair codes and inbound messages are dropped inside the loop. Task 1.13 (pairing) and task 1.14
  (outbox) must give `run` a sink for them before they can serve or store those events.
- `Sessions::run` leaves cancellation to the caller: the server spawns it, aborts the task, then
  calls `Sessions::stop`. A ban reaches the loop as `ProtocolEvent::LoggedOut`, so the adapter in
  task 1.8 must map a ban to that event with its reason.

- `fastwa-whatsapp` buffers: `TokioWebSocketTransportFactory` offers no setting for the WebSocket read
  and write buffers or the rustls buffers, so sessions keep the library defaults, not 16 KB. Getting
  16 KB means a `TransportFactory` of our own on `tokio-websockets` (`Config` and `Limits`), measured
  in the soak test first.
- `tests/sessions/protocol_contract.rs`: the run against the real adapter is `#[ignore]` and reads
  `FASTWA_MOCK_WS_URL`. The library's mock server is a private image pinned by digest in its CI, so the
  test has never run here. Wire it once the image is available.
- `fastwa-whatsapp` start: the library retries connect-stage failures (DNS, TLS, refused socket) inside
  its own run loop with its own backoff and raises no event, so `Sessions` shows `STARTING` until a
  connection or a protocol failure arrives. Add a start deadline in `Sessions::run` or a connect-failure
  hook upstream.
- `fastwa-whatsapp` events: the library hands events to the adapter through a mailbox of 256 and drops
  an event when it is full. Task 1.14 must install the library's inbound durability hook so an inbound
  message is written to the outbox before it is acknowledged, which removes the drop.
- `fastwa-whatsapp` events: group, channel and broadcast chats are filtered in `map_event` through
  `ChatId::is_direct`. The library still decrypts them, because sender keys need that.
- `fastwa-whatsapp` errors: library error text is never forwarded, because it can carry chat ids. Only
  a refusal code, `NotConnected` or the fixed text `request failed` leaves the adapter.
- `fastwa-whatsapp` history: `skip_history_sync` acknowledges history notifications and drops the
  payload. The advertised `DeviceProps` history settings are left at the library default so the
  linked-device profile looks like WhatsApp Web.
- `deny.toml`: RUSTSEC-2026-0543 (chrono unmaintained, no fix) is ignored because whatsapp-rust and its
  `wacore` crate expose chrono types in their event structs and cannot be built without it. Drop the
  ignore when upstream moves off chrono.
