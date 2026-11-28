# Open work

- `fastwa-store` keys: Argon2 parameters are the crate defaults and are not stored per key. Raising
  them needs a `params` column and a rehash on the next successful verify.
- `fastwa-server` auth: a key changed by editing the store directly, not through `/api/v2/keys`, stays
  valid in the 30-second cache for up to 30 seconds. The routes forget the key at once.
- `fastwa-server` unseal: the request buffer of a JSON body is wiped only when axum hands over an
  unshared buffer. hyper's own read buffer, the socket buffers and the environment variable
  `FASTWA_MASTER_KEY` are not wiped. `main` does not clear the variable after reading it, because
  `std::env::remove_var` is unsafe.
- `fastwa-server` hardening: `tests/security/process.rs` proves the process calls and the `RLIMIT_CORE`
  value in the test process. It does not start the image, so a stack file that overrides the ulimit is
  not caught. Add a drill that runs the image with `--ulimit core=0` and reads `/proc/1/limits` when
  `deploy/wavely-stack.yml` exists.
- `fastwa-server` scopes: the route table in `scopes.rs` is written by hand. A route added by a later
  task answers only to the admin key until it gets a row. The send cap counts `POST /api/sendText` and the
  media sends; add each new send route to it with its row. The media routes and `GET /api/files/{token}`
  check the session and recipient in their handlers, so a new route with a large or streamed body does the same.
- `fastwa-server` scopes: the daily cap is counted per UTC day before the send, so a refused send uses
  one. The overlap of a rotation is counted in whole seconds, so it may end up to one second early.
- `fastwa-server` rotation: rotating the worker key online lasts until the next start, which restores
  `WAHA_API_KEY`. Wavely must write the new value into the worker's environment before a restart.
- `fastwa-store` reads: one read connection behind a mutex, used from async code. Replace it with a
  small pool or `spawn_blocking` if read concurrency shows up in the soak test.

- `fastwa-core::sessions::Sessions::run` keeps the latest QR value per session (`QrSlots`) and
  queues acks, presence and status changes on the outbox through `with_outbox`, with a plain commit:
  a crash between the event and its commit loses it. Only messages, edits, deletes and reactions go
  through the durability hook and are at-least-once. The pair code reaches the caller through
  `Protocol::request_pair_code`, not through the loop.
- `fastwa-core::pairing`: a QR value is served for 60 seconds after `run` receives it, because
  `ProtocolEvent::Qr` carries no timeout. WhatsApp's first code lasts 60 seconds and later ones 20,
  and the library sends a new event for each, so a stale code is only served if the library stalls.
  Carry the library's timeout on the event if that ever shows.
- `Sessions::run` leaves cancellation to the caller: the server spawns it, aborts the task, then
  calls `Sessions::stop`. A ban reaches the loop as `ProtocolEvent::LoggedOut`, so the adapter in
  task 1.8 must map a ban to that event with its reason.

- `fastwa-whatsapp` buffers: `SessionTransport` sets the WebSocket frame size and flush threshold to 16 KB
  and the media client's ureq buffers stay at 16 KB. `tokio-websockets` and rustls grow their read
  buffers on demand and expose no setting for them, so the saving is unmeasured. Read it from
  `Client::resource_report()` in the soak test, and confirm in the live check that WhatsApp accepts
  16 KB frames. `Limits` (64 MiB inbound payload) is left at the library default.
- `fastwa-whatsapp` proxy: the live check of task 1.23 (two sessions through two real proxies, DNS capture
  on the host) has not run. The `SessionTransport` and the media client both go through the proxy, and the
  tests use a recording dialer, so the DNS claim rests on the SOCKS5 name type and `socks5h` in ureq. A
  proxy given as a name is resolved by the host, as in spike S5. Without a proxy, ureq may still read
  `HTTP_PROXY` and `ALL_PROXY` from the environment for media traffic; set none on the worker.
- `fastwa-whatsapp` proxy: after a proxy failure the library keeps retrying the dial inside its own loop
  until `Sessions::run` calls `Protocol::start` again and replaces the bot. Each retry goes through the
  proxy only. Make `Sessions::run` call `Protocol::stop` before its backoff sleep if the idle retries cost
  too much.
- `tests/sessions/protocol_contract.rs`: the run against the real adapter is `#[ignore]` and reads
  `FASTWA_MOCK_WS_URL`. The library's mock server is a private image pinned by digest in its CI, so the
  test has never run here. Wire it once the image is available.
- `fastwa-whatsapp` start: the library retries connect-stage failures (DNS, TLS, refused socket) inside
  its own run loop with its own backoff and raises no event, so `Sessions` shows `STARTING` until a
  connection or a protocol failure arrives. Proxy failures are the exception: `SessionTransport` raises
  a disconnect with reason `proxy_unreachable`. Add a start deadline in `Sessions::run` or a
  connect-failure hook upstream for the rest.
- `fastwa-whatsapp` events: the library hands events to the adapter through a mailbox of 256 and drops
  an event when it is full. `main` installs the library's inbound durability hook, so inbound messages
  skip the mailbox and are written to the outbox before they are acknowledged.
- `fastwa-whatsapp` inbound: the hook writes the outbox batch and then the recent-ids rows in two
  commits. A failure between them returns an error, WhatsApp redelivers, and both writes are idempotent.
  A refusal on a nearly full disk reaches the library as an error and leaves no log line of ours.
- `fastwa-core` events: `body` is empty for a message with no text or caption. `from` or `to` is `null`
  on the linked account's side; WAHA fills it with the account's id.
  A phone-sent message always reads `source: "app"`. `message.edited` and `message.revoked` build their
  action `id` from the target message id, and `message.reaction` builds its `id` from a hash, because
  `ProtocolEvent` does not carry the id of the action message.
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

- `fastwa-store` signal state: `SignalState::list` opens every row of a kind, so
  `get_max_prekey_id`, `delete_expired_tc_tokens` and the sent-message sweep decrypt all of them. They
  run on prekey upload and on maintenance timers only. Add a keys-only listing if the soak test shows
  them on a hot path.
- `fastwa-whatsapp` backend: pending-inbound rows live under the `pending_inbound` kind. The library
  sweeps expired ones through `delete_expired_pending_inbound`, which this backend leaves at the default
  `Ok(0)`, so a row whose message is never redelivered stays. Group metadata is not persisted either;
  the library falls back to its own cache and a fetch.
- `fastwa-store` outbox: the sender calls `Outbox::compact` once a minute. The 1 GB cap counts each
  row's sealed body plus 256 bytes. Rows still waiting for delivery are never
  compacted, so a Wavely outage longer than the cap fills the disk, and the disk high-water marks of
  task 1.22 are the only limit.
- `fastwa-whatsapp` backend: `store_sent_message` has no row cap. The library's in-memory backend caps
  at 4,096 rows; here the sweep by `delete_expired_sent_messages` is the only bound.
- Memory budget: the 64 MB LRU covers rows read through `SessionBackend` only. The library's own
  per-client caches (signal write-behind, device lists, group metadata) sit outside it until the soak
  test says whether to move them in.
- `fastwa-server` logs: the server writes no per-request line, so the design's request id on every
  line is not built. Add a request-id layer with the first route that logs per request.
- `fastwa-server` shutdown: `terminate_signal` is not driven by a test, since a test cannot send
  `SIGTERM` to itself without unsafe code. `serve` and its drain window are tested with a shutdown
  future. `main` marks the worker as draining when the signal arrives, which `/readyz` reports; that
  wiring in `main` has no test.
- `fastwa-server` main: `main` builds the `Capacity` that the inbound hook reads and replaces the one
  `AppState::new` made, because the protocol is built before the state. Nothing tests that wiring, since
  `main` is a binary.
- `fastwa-server` resources: `LinuxStats` reads cgroup v2 only. On cgroup v1 it falls back to
  `/proc/meminfo`, which reports the host and not the container limit. Memory and disk are sampled
  every 5 seconds and on `/readyz`, `/api/v2/server/load` and `POST /api/sessions`, so a burst between
  samples can pass a mark. `Capacity` keeps the last decision when a sample fails.
- `fastwa-server` presence: `PresenceBook` holds one entry per subscribed chat with no cap, and
  `lastSeen` is always `null` because `ProtocolEvent::Presence` carries no timestamp.

- `fastwa-server` resume: `sessions::resume` starts stored sessions whose status is `WORKING`, at boot
  when the store is unsealed and after `POST /api/v2/unseal`. A graceful shutdown runs `Sessions::stop`,
  which writes `STOPPED`, so only a crash or `kill -9` leaves `WORKING` rows to resume. Task 1.26 decides
  whether shutdown should keep the status, and whether `STARTING` and `SCAN_QR_CODE` rows resume too.
  Resume starts every session at once; the start limiter in `Sessions` is the only throttle.
- `fastwa-server` proxy: the update route accepts a proxy change while the session runs and applies it
  at the next start. A failed proxy lookup in the sealed store makes `Protocol::start` fail with
  `could not read the session proxy`, so the session retries with backoff instead of connecting.
- `fastwa-server` sessions: lifecycle routes share one lock, so a slow `Protocol::stop` or `logout`
  holds up every other lifecycle call. Make it one lock per session name if a drill shows it.
- `fastwa-server` sessions: `PUT` reads the stored record and writes it back through
  `SessionStore::put`, so a status change between the read and the write can leave a stale status in
  the database. The in-memory state, which the routes report, is not affected. A `set_config` on the
  store closes the gap.
- `fastwa-server` sessions: `GET /api/sessions/{name}/capping` always reports `NONE` and no quota,
  and a deleted session keeps its entry in the in-memory state map until restart.
- `fastwa-core` sessions: `me` lives in the in-memory session state only, set from `ProtocolEvent::Connected`
  and cleared on any other status. A session record has no column for it, so after a restart the
  session reports no `me` until it connects again, and WAHA's `me.lid` and `me.jid` are not sent. Add a
  sealed column and a `set_me` on `SessionStore` if a reader needs it while the session is down.
- `fastwa-server` webhooks: a delivery waits for the whole HTTP call on a blocking thread, one per
  request in flight, so the 32-request cap is also a cap of 32 blocked threads. A timeout is 10 seconds
  for the whole request. `config.webhooks[0].retries` is accepted and stored but ignored: every session
  follows the fixed schedule in `docs/api/webhooks.md`.
- `fastwa-server` webhooks: the sender polls the outbox every 200 ms when idle, and acts on a row's
  session settings as they are at delivery time. A session deleted while events wait drops them as
  delivered. Dead letters are listed and replayed through the v2 routes; the list takes
  only `limit` and `session`, so a worker with more than 1000 held needs a replay before the rest show.
- `fastwa-server` webhooks: the outbox is read through the store's single read connection, so a large
  `due` list contends with API reads. The list is capped at 32 rows per session.

- `fastwa-store` recent messages: the chat column holds an HMAC-SHA256 of the chat id under the data
  key, so the route can still look rows up by chat. Message ids and timestamps stay in the clear, and
  recent ids cannot be read or written while the store is sealed.
- `FASTWA_RESEND_PENDING=true`: recovery runs once at start. A worker that starts sealed cannot read the
  sealed request of a pending row, so that row stays `pending` until the next restart. Spike S8 decides
  whether the flag is ever turned on; if it is, run recovery again after unseal.
- `fastwa-core::messages`: a send that WhatsApp refused with `NotConnected` is stored `failed` with
  code `0`. A connection failure after the library accepted the message is stored `unknown`.
- `fastwa-server` sending: `sendSeen`, `startTyping`, `stopTyping`, edit and delete answer `422` for a
  session that is `STARTING`, `SCAN_QR_CODE` or `FAILED`, where WAHA waits up to a timeout for `WORKING`.
- `fastwa-store` migrations: `0005_sends.sql`, `0006_recent_messages.sql` and `0007_recent_chat_hash.sql` are numbered by their place in
  the `MIGRATIONS` array. Other tasks that add a migration must renumber on merge.
- Message ids are generated in `fastwa-core::messages` in WhatsApp Web's shape, `3EB0` and 18 hex
  characters, from the standard library's random hasher seeds. The library's own generator needs a live
  client and only hashes random bytes, so it adds nothing; swap it in if WhatsApp ever checks the shape.

- `tests/compat`: the `location` field of `message` payloads is not replayed, and the fixtures for
  `sendImage`, `sendVideo`, `sendVoice` and `sendFile` are written from WAHA's request shapes, not
  captured from Wavely's adapter.
- `tests/compat`: the answers only WAHA produces are not replayed: a `CAPPED` capping status, a send
  answer of `{"key": {"id": ...}}` or a serialized object id, and the transport cases of Wavely's
  client (timeouts, refused connections, redirects). FastWA never emits them, so the fixtures cover
  what it does emit.

- Image: no `HEALTHCHECK`. The runtime image has no `curl` and the design names no health command.
  Add a `fastwa healthcheck` subcommand that calls `/healthz`, or set the check in the stack file,
  when `deploy/wavely-stack.yml` is written.
- Image: the ffmpeg build the design lists (LGPL, pinned by checksum) is added with task 2.5, which
  introduces the first caller. The runtime stage is `bookworm-slim`, so `dash` and `bash` remain in
  the image, as the design chose; the user has the `nologin` shell. Move to a distroless base if the
  shell is ever a finding.
- Release: Trivy runs with `--ignore-unfixed`. Without it the image reports 35 HIGH or CRITICAL
  findings (for example `zlib1g` CVE-2023-45853, `will_not_fix` in Debian 12), so the gate would
  block every release. Review the unfixed list at each release and drop the flag if the base changes.
- Release: the arm64 build runs under QEMU on an amd64 runner, so a cold arm64 build is slow. The
  cache scopes keep later releases quick. A native arm64 runner is the next step if cold builds hurt.
- Release: action references use version tags, not commit SHAs, and the base images are pinned by
  digest, which Dependabot or Renovate must bump. No bot is configured yet.
- Release: the workflow has been checked with actionlint and the image built, scanned and run
  locally; the workflow itself has not run on GitHub. Task 1.25's done-when needs a pushed tag and a
  pull from a Wavely host.

- Drills: nothing has run against a live container. The crash drill uses the messages route as the
  oracle for ids seen before a kill, which needs the inbound hook to record the person's own-chat
  messages there. If it does not, read the ids from a receiver that answers `503` first instead.
- Drills: `docker restart` sends `SIGTERM`, which writes `STOPPED`, so the restart drill starts the
  sessions itself. The resume-on-boot path is covered by the crash drill only. Decide whether shutdown
  should keep `WORKING` so a plain restart resumes sessions, as the resume entry above asks.
- `fastwa-whatsapp` media: a voice note is sent without `seconds` or a waveform, and a video without `seconds`,
  so WhatsApp shows `0:00` until the clip plays. Reading the Ogg page granule gives the length of an Opus
  note; a video needs its container header read.
- `fastwa-whatsapp` media: `send_media` has been exercised only through the fake `Protocol`, the staging
  encryption (decrypts with the library's own routine) and the offset reads the upload resumes from. The
  upload to WhatsApp's media host and the resume of a dropped chunk run inside `Client::upload_stream`,
  which checks for a partial upload on files of 5 MiB or more; no test reaches it without a live session.
- Media memory: the test that a 25 MB send adds under 8 MB of RSS belongs to the drills and has not run.
  The v1 base64 routes hold the whole JSON body in memory, about 1.4 times the file, by design.
- `fastwa-server` media: the spool writes run on the request's task, 64 KB at a time, and block a Tokio
  worker for the length of each write. Move them to `spawn_blocking` if the soak test shows stalls.
- `fastwa-server` multipart: a file that contains the boundary text, followed by anything other than a line
  break or `--`, is refused with `400` instead of being read as data. Wavely draws random 60-character
  boundaries, so it never collides.

- Video conversion tests: the tests that need a real ffmpeg are `#[ignore]` in `tests/media/convert.rs`, because
  the gate container has none. They cover a WebM becoming an MP4 that decodes with H.264 and AAC, the seccomp
  filter killing a socket call, and the memory limit. Run them against the pinned build with
  `FASTWA_TEST_FFMPEG=<path to ffmpeg> cargo build -p fastwa-server && cargo test -p fastwa-tests --test media -- --ignored`.
  The first run, on x86-64 against `ffmpeg-n8.1.3-27-g8dca1586f4-linux64-lgpl-8.1`, passed. Add the step to CI
  once the workflow downloads the build.
  To fetch the build again, take `FFMPEG_TAG`, `FFMPEG_BUILD` and the amd64 sha256 from the `ffmpeg` stage of the
  `Dockerfile`, download
  `https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/<FFMPEG_TAG>/ffmpeg-<FFMPEG_BUILD>-linux64-lgpl-8.1.tar.xz`,
  check it with `sha256sum -c`, unpack it, and point `FASTWA_TEST_FFMPEG` at its `bin/ffmpeg`. The binary must run
  inside the gate container, so unpack it where the container can read it.
- Video conversion image: the ffmpeg stage builds for amd64 and arm64 and checks both sha256 sums, but the full
  image has not been built and run with a conversion. The seccomp list is written from an strace of one
  x86-64 conversion plus the syscalls glibc and ffmpeg's other code paths are known to use; the arm64 list is
  untested. A call outside the list kills ffmpeg and the send answers `422`, so a missing syscall shows as
  failed conversions, not as a hole.
- Video conversion build: the pinned BtbN build is about 140 MB, more than the design's 60 MB, because it links
  every codec and protocol. The sandbox (no network syscalls, `-protocol_whitelist file`) is what keeps those
  unused parts inert. A custom build with only the MP4, Matroska and AVI demuxers, the VP8, VP9, H.264 and
  Opus decoders and the OpenH264 and AAC encoders would be about a tenth of the size. The build is LGPL v3 with
  OpenH264 (BSD) compiled in; shipping it needs the source offer for the pinned tag, and H.264 patent licences
  are the operator's. Neither is in the image yet.
- Video conversion tmpfs: the worker checks that `FASTWA_SCRATCH_DIR` is a tmpfs but cannot mount one, because the
  container drops every capability. The stack file must give `/scratch` as a tmpfs of 128 MB; without it every
  conversion answers `500`.
- Video conversion: audio is re-encoded to AAC at 128 kbit/s and video to H.264 at 1500 kbit/s, whatever the
  source. A video with no video stream, or an audio-only WebM sent as `voice`, is not converted.

- `fastwa-whatsapp` inbound media: the download runs inside the library's durability hook, before the batch is
  acknowledged and committed, so a slow 25 MB download delays the acknowledgement of every message in its
  batch. A redelivered batch downloads again and leaves a file that expires unread. Move the download behind
  the commit, and rewrite the queued event, if the soak test shows acknowledgement lag.
- `fastwa-server` files: the token is bound to the session by an optional `session` query parameter on
  `GET /api/files/{token}`: a different session is `404`. Wavely does not send it, so it sees every file with
  the admin key. A key limited to some sessions sees only the files of those sessions.
- `fastwa-server` files: a burst of inbound media counts against the 2 GiB spool quota for 24 hours plus
  `WHATSAPP_FILES_LIFETIME` seconds, and a full spool leaves `media` null. Delivery does not shorten a
  file's life. Shorten it to the delivery time plus the lifetime if the quota fills.
- `fastwa-whatsapp` inbound media: only image, video, audio and document messages are mapped. Stickers,
  locations, contacts and polls carry no `media`, and a media message missing its path, key or hashes is
  treated as having none.
- `fastwa-store` backup: the snapshot is staged as a file in the data directory before it streams, so
  a backup needs free disk equal to the database. A crash mid-request leaves `fastwa.db.snapshot-*`
  behind and nothing sweeps it; add a sweep at start if it ever shows. `fastwa restore` needs the
  worker's environment (`WAHA_API_KEY` included) because it reads the config, and it refuses to
  replace an existing store instead of moving it aside.
- `fastwa-store` audit: the `audit` table is written by the backup and session-move routes and has no
  reader and no retention. Add a listing route and a sweep with task 2.10.
- `fastwa-store` moves: an export bundle and the opened `SessionBundle` hold keys in ordinary `String`s
  and `Vec`s that are not zeroized when freed, and the whole bundle is built in memory, so a session
  with a very large key table costs that much RAM twice. The export hold is a row in `meta`, so a
  session whose hold outlives its move (the caller died between export and confirm) needs an operator
  to call rollback with `confirmNotImported: true` or confirm. Pending webhook events of a confirmed session are dropped as delivered,
  like those of a deleted session.
- `fastwa-server` metrics: `/metrics` is open on its own port with no key, so the port must stay on the
  private overlay. `fastwa_outbox_oldest_pending_seconds` runs one query over the pending rows on every
  scrape; if a long Wavely outage leaves hundreds of thousands pending, scrape less often or keep the
  oldest pending row in a counter. `fastwa_webhook_dead_total` counts moves since the process started and
  restarts at 0, so alert on `fastwa_webhook_dead_letters`, the rows still held. The clock-drift alert
  compares the worker with the Prometheus server, so it is only as right as that server's clock.

- `fastwa-mcp` scopes: the server has no route that reports a key's scopes, so `FASTWA_MCP_SCOPES`,
  `FASTWA_MCP_ALLOWED_RECIPIENTS` and `FASTWA_MCP_DAILY_SEND_CAP` are configured copies of what task 2.10
  stores on the key. Read them from the key through a v2 route once one exists. The scope names now
  follow 2.10; `admin` stays an MCP-only name for the tools only the worker key may run. `get_send_status`
  answers `403` to a scoped key until `GET /api/v2/sends/{key}` gets a row in the scope table.
- `fastwa-mcp` send cap: the count is in memory and resets when the process restarts, so a restart loop
  lifts the cap. FastWA's own per-key cap from 2.10 is the durable one.
- `fastwa-mcp` media: `send_media` calls the v1 `sendImage`, `sendVideo`, `sendVoice` and `sendFile`
  routes with base64 JSON, so it is bounded by `FASTWA_MAX_BODY_BYTES`. Move it to `POST /api/v2/send/media`, which now exists.
- `fastwa-mcp` HTTP: the transport has no session id and no server-sent stream, and it answers one
  message per `POST`. Add them if a client needs notifications from the server.
- `fastwa-mcp` logs: the tool line goes to standard error with `eprintln`, without the structured JSON
  the server writes. The request id in it is the JSON-RPC id, not a FastWA request id.

- `fastwa-core` sessions: `reason` is a fixed value kept in the in-memory state, so a restart drops it
  and a `FAILED` session read from the store alone has none. The logout code and the length of a
  temporary ban are no longer carried anywhere, because library text and numbers stay out of the
  reason; the operator reads the phone for them.
- `docs/api` parity: `tests/server/docs_parity.rs` checks that each route has a heading, a request, a
  `Response 2xx` and an errors table or line. It cannot check that the error list is complete; that stays
  a review item.

- `fuzz/`: the targets reach serde and the domain-type deserializers only. Validation inside handlers
  (session config, webhook URLs) needs an `AppState` and is not fuzzed, and query-string structs have
  no target. The nightly workflow has not run on GitHub yet; the same `cargo fuzz run` arguments ran
  locally for 60 seconds per target with no crash.
- `fastwa-server` files: a spool file kept across a restart counts against the spool quota only after it
  is read once, because the worker re-registers it then. Until then the quota reads low by the size of
  the kept files. A start that is sealed serves no file until `POST /api/v2/unseal`.
- Video conversion Landlock: the read-only path list in `sandbox.rs` comes from what the dynamic loader needs,
  not from a trace of a conversion. Run the ignored tests in `tests/media/convert.rs` against the pinned ffmpeg
  on x86-64 and arm64; a path that is missing shows as a failed conversion. The Landlock test in
  `tests/media/landlock.rs` enforced on the gate container's kernel (5.15, WSL2); it reports and passes where
  the kernel has no Landlock.

- Canary findings, 2026-11-28: a graceful restart (`docker restart`) leaves every session `STOPPED`, so
  a worker restarted by an operator comes back with no session running until something calls start;
  only a kill resumes sessions by itself. Decide whether a graceful stop should keep `WORKING` in the
  store. A sealed worker also stays down after any restart until the master key arrives, so the
  canary needs the unseal call after every restart.
