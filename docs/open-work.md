# Open work

- `fastwa-store` keys: Argon2 parameters are the crate defaults and are not stored per key. Raising
  them needs a `params` column and a rehash on the next successful verify.
- `fastwa-server` auth: a key changed by editing the store directly, not through `/api/v1/keys`, stays
  valid in the 30-second cache for up to 30 seconds. The routes forget the key at once.
- `fastwa-server` unseal: the request buffer of a JSON body is wiped only when axum hands over an
  unshared buffer. hyper's own read buffer, the socket buffers and the environment variable
  `FASTWA_MASTER_KEY` are not wiped. `main` does not clear the variable after reading it, because
  `std::env::remove_var` is unsafe.
- `fastwa-server` scopes: the route table in `scopes.rs` is written by hand. A route added by a later
  task answers only to the admin key until it gets a row. The send cap counts `POST /api/v1/sendText` and the
  media sends; add each new send route to it with its row. The media routes and `GET /api/v1/files/{token}`
  check the session and recipient in their handlers, so a new route with a large or streamed body does the same.
- `fastwa-server` scopes: the daily cap is counted per UTC day before the send, so a refused send uses
  one. The overlap of a rotation is counted in whole seconds, so it may end up to one second early.
- `fastwa-server` rotation: rotating the worker key online lasts until the next start, which restores
  `FASTWA_API_KEY`. Wavely must write the new value into the worker's environment before a restart.
- `fastwa-store` reads: four read-only connections in a pool, and every async read method runs on
  `spawn_blocking`. Four reads stay synchronous because their callers are: `session_network` (used by
  `SessionProxies::proxy`, a synchronous port, and by the webhook sender), `schema_version`,
  `live_inbound_file_ids` (spool open at start) and `inbound_file_count`. Each takes a pooled
  connection for one lookup. Move them behind `spawn_blocking` if a drill shows them on a hot path.

- `fastwa-core::sessions::Sessions::run` keeps the latest QR value per session (`QrSlots`) and
  queues acks, presence and status changes on the outbox through `with_outbox`, with a plain commit:
  a crash between the event and its commit loses it. Only messages, edits, deletes and reactions go
  through the durability hook and are at-least-once. The pair code reaches the caller through
  `Protocol::request_pair_code`, not through the loop.
- `fastwa-core::pairing`: a QR value is served for 60 seconds after `run` receives it, because
  `ProtocolEvent::Qr` carries no timeout. WhatsApp's first code lasts 60 seconds and later ones 20,
  and the library sends a new event for each, so a stale code is only served if the library stalls.
  Carry the library's timeout on the event if that ever shows.
- `Sessions::run` leaves cancellation to the caller: the server spawns it, aborts the task, waits up to 5
  seconds for it to end, then calls `Sessions::stop`.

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
- `tests/sessions/protocol_contract.rs`: the run against the real adapter is `#[ignore]` and reads
  `FASTWA_MOCK_WS_URL`. The library's mock server is a private image pinned by digest in its CI, so the
  test has never run here. Wire it once the image is available.
- `fastwa-whatsapp` start: the library retries connect-stage failures (DNS, TLS, refused socket) inside
  its own run loop with its own backoff and raises no event, so `Sessions` shows `STARTING` until a
  connection or a protocol failure arrives. Proxy failures are the exception: `SessionTransport` raises
  a disconnect with reason `proxy_unreachable`. For the rest, `Sessions::run` fails the session with
  `start_failed` after `FASTWA_START_DEADLINE_SECONDS`, so a refused socket and a DNS failure share one
  reason; `connect_refused` is kept for refusals WhatsApp sends. A connect-failure hook upstream would
  tell them apart. The deadline covers the time after `Protocol::start` returns, not the call itself.
- `fastwa-whatsapp` events: the library hands events to the adapter through a mailbox of 256 and drops
  an event when it is full. `main` installs the library's inbound durability hook, so inbound messages
  skip the mailbox and are written to the outbox before they are acknowledged.
- `fastwa-whatsapp` inbound: the hook writes the outbox batch, the Signal state and the recent-ids
  rows in one commit, and downloads media at most 8 at a time across the worker. A refusal on a nearly
  full disk reaches the library as an error and leaves no log line of ours.
- `fastwa-core` events: `body` is empty for a message with no text or caption. `to` of `message.ack` is
  always `null`; WAHA may fill it with the account's id.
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
- `fastwa-whatsapp` backend: pending-inbound and sent-message rows start with an 8-byte big-endian
  timestamp in seconds, which `delete_expired_pending_inbound` and `delete_expired_sent_messages` read.
  A pending-inbound row written by an earlier build has no stamp, so its first 8 bytes are read as one.
  Such a row exists only between decrypt and commit and WhatsApp redelivers it; migration 0015 deleted
  the unstamped rows. The
  sent-message cap of 4,096 rows counts in memory; the first `store_sent_message` after a start reads
  every sent-message row of the session once, and a sweep or a take adjusts the count. Group metadata
  is not persisted either; the library falls back to its own cache and a fetch.
- `fastwa-store` outbox: the sender calls `Outbox::compact` once a minute. The 1 GB cap counts each
  row's sealed body plus 256 bytes. Rows still waiting for delivery are never
  compacted, so a Wavely outage longer than the cap fills the disk, and the disk high-water marks of
  task 1.22 are the only limit.
- Memory budget: the 64 MB LRU covers rows read through `SessionBackend` only. The library's own
  per-client caches (signal write-behind, device lists, group metadata) sit outside it until the soak
  test says whether to move them in.
- `fastwa-server` logs: the request id rides on a tracing span, so it appears on lines written inside
  a handler and on the debug-level request line. A task that a request spawns, such as a session loop
  it starts, writes lines without the id. The `/metrics` router sets none.
- `fastwa-server` shutdown: `terminate_signal` is not driven by a test, since a test cannot send
  `SIGTERM` to itself without unsafe code. `serve` and its drain window are tested with a shutdown
  future. `main` marks the worker as draining when the signal arrives, which `/readyz` reports; that
  wiring in `main` has no test.
- `fastwa-server` main: `main` builds the `Capacity` that the inbound hook reads and replaces the one
  `AppState::new` made, because the protocol is built before the state. Nothing tests that wiring, since
  `main` is a binary.
- `fastwa-server` resources: `LinuxStats` reads cgroup v2 only. On cgroup v1 it falls back to
  `/proc/meminfo`, which reports the host and not the container limit. Memory and disk are sampled
  every 5 seconds and on `/readyz`, `/api/v1/server/load` and `POST /api/v1/sessions`, so a burst between
  samples can pass a mark. `Capacity` keeps the last decision when a sample fails.
- `fastwa-server` presence: `PresenceBook` keeps the newest 1,000 subscribed chats per session and drops
  the oldest beyond that, so a subscription past the cap stops reporting. `lastSeen` is always `null` because `ProtocolEvent::Presence` carries no timestamp.

- `fastwa-server` resume: `sessions::resume` starts every stored session that was `WORKING` or `STARTING`,
  at boot when the store is unsealed and after `POST /api/v1/unseal`. Resume starts them all at once; the
  start limiter in `Sessions` is the only throttle. A session that was `FAILED` and retrying with backoff
  when the worker stopped stores `FAILED`, so it does not resume; start it again.
- `fastwa-server` proxy: the update route accepts a proxy change while the session runs and applies it
  at the next start. A failed proxy lookup in the sealed store makes `Protocol::start` fail with
  `could not read the session proxy`, so the session retries with backoff instead of connecting.
- `fastwa-server` sessions: `GET /api/v1/sessions/{name}/capping` always reports `NONE` and no quota.
- `fastwa-server` webhooks: a delivery waits for the whole HTTP call on a blocking thread, one per
  request in flight, so the 32-request cap is also a cap of 32 blocked threads. A timeout is 10 seconds
  for the whole request. `config.webhooks[0].retries` is accepted and stored but ignored: every session
  follows the fixed schedule in `docs/api/webhooks.md`.
- `fastwa-server` webhooks: the sender polls the outbox every 200 ms when idle, and acts on a row's
  session settings as they are at delivery time. A session deleted while events wait drops them as
  delivered. Dead letters are listed and replayed through the v2 routes; the list takes
  only `limit` and `session`, so a worker with more than 1000 held needs a replay before the rest show.
- `fastwa-server` webhooks: the outbox is read through the store's pool of four read connections, so a
  large `due` list holds one of them while it runs. The list holds at most as many rows as the sender has free in-flight places (32 at most), for all sessions together.

- `fastwa-store` recent messages: the chat column holds an HMAC-SHA256 of the chat id under the data
  key, so the route can still look rows up by chat. Message ids and timestamps stay in the clear, and
  recent ids cannot be read or written while the store is sealed.
- `fastwa-core::messages`: a send that WhatsApp refused with `NotConnected` is stored `failed` with
  code `0`. A connection failure after the library accepted the message is stored `unknown`.
- `fastwa-server` sending: `sendSeen`, `startTyping`, `stopTyping`, edit and delete wait 10 seconds for
  a `STARTING` session, the value of WAHA's `WAIT_STATUS_TIMEOUT`, with no setting to change it. WAHA also
  waits that long for `SCAN_QR_CODE` and `FAILED`; FastWA answers those at once, because a scan needs a
  person and a failed session retries on its own backoff. `sendText` and the media sends do not wait.
- Message ids are generated in `fastwa-core::messages` in WhatsApp Web's shape, `3EB0` and 18 hex
  characters, from the standard library's random hasher seeds. The library's own generator needs a live
  client and only hashes random bytes, so it adds nothing; swap it in if WhatsApp ever checks the shape.

- `tests/contract`: the `location` field of `message` payloads is not replayed, and the fixtures for
  `sendImage`, `sendVideo`, `sendVoice` and `sendFile` are written from WAHA's request shapes, not
  captured from Wavely's adapter.
- `tests/contract`: the answers only WAHA produces are not replayed: a `CAPPED` capping status, a send
  answer of `{"key": {"id": ...}}` or a serialized object id, and the transport cases of Wavely's
  client (timeouts, refused connections, redirects). FastWA never emits them, so the fixtures cover
  what it does emit.

- Image: the runtime stage is `bookworm-slim`, so `dash` and `bash` remain in
  the image, as the design chose; the user has the `nologin` shell. Move to a distroless base if the
  shell is ever a finding.
- Release: Trivy runs with `--ignore-unfixed`. Without it the image reports 35 HIGH or CRITICAL
  findings (for example `zlib1g` CVE-2023-45853, `will_not_fix` in Debian 12), so the gate would
  block every release. Review the unfixed list at each release and drop the flag if the base changes.
- Release: actions are pinned to commits, and the base images and Trivy to digests, which Dependabot or
  Renovate must bump. No bot is configured yet.
- Release: ran as v1.0.0, v1.0.1 and v1.0.2; the image Wavely's stack pins by digest was pushed by it.
- Drills: the crash and soak drills have not run against a live container (the image drill runs in `checks.yml`). The crash drill uses the messages route as the
  oracle for ids seen before a kill, which needs the inbound hook to record the person's own-chat
  messages there. If it does not, read the ids from a receiver that answers `503` first instead.
- `fastwa-core::duration` media: a voice note is sent without a waveform, because computing one needs the decoded
  samples and FastWA holds only the Opus stream; WhatsApp draws a flat bar until the note plays. `seconds` is
  read only from Opus in Ogg, from MP4 and QuickTime `mvhd`, and from a WebM `Duration`; another container,
  or a WebM that Chrome's recorder wrote without a `Duration`, is sent without `seconds`.
- `fastwa-whatsapp` media: `send_media` has been exercised only through the fake `Protocol`, the staging
  encryption (decrypts with the library's own routine) and the offset reads the upload resumes from. The
  upload to WhatsApp's media host and the resume of a dropped chunk run inside `Client::upload_stream`,
  which checks for a partial upload on files of 5 MiB or more; no test reaches it without a live session.
- Media memory: the test that a 25 MB send adds under 8 MB of RSS belongs to the drills and has not run.
  The v1 base64 routes hold the whole JSON body in memory, about 1.4 times the file, by design.
- `fastwa-server` multipart: a file that contains the boundary text, followed by anything other than a line
  break or `--`, is refused with `400` instead of being read as data. Wavely draws random 60-character
  boundaries, so it never collides.

- Video conversion tests: the tests that need a real ffmpeg are `#[ignore]` in `tests/media/convert.rs`, because
  the gate container has none. They cover a WebM becoming an MP4 that decodes with H.264 and AAC, the seccomp
  filter killing a socket call, and the memory limit. Run them against the pinned build with
  `FASTWA_TEST_FFMPEG=<path to ffmpeg> cargo build -p fastwa-server && cargo test -p fastwa-tests --test media -- --ignored`.
  The first run, on x86-64 against `ffmpeg-n8.1.3-27-g8dca1586f4-linux64-lgpl-8.1`, passed. A second run, on
  2026-11-28, used the `ffmpeg` and `fastwa` binaries copied out of the built image `fastwa:dev` with
  `docker create` and `docker cp`, once with the debug helper and once with the image's own `fastwa` as
  `FASTWA_TEST_HELPER`; all four tests passed on the gate container's 5.15 WSL2 kernel. Copy the binary onto the
  container's own filesystem first: from a Windows bind mount (9p) the Landlock helper cannot start it and the
  conversion answers `422`. Add the step to CI once the workflow downloads the build.
  To fetch the build again, take `FFMPEG_TAG`, `FFMPEG_BUILD` and the amd64 sha256 from the `ffmpeg` stage of the
  `Dockerfile`, download
  `https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/<FFMPEG_TAG>/ffmpeg-<FFMPEG_BUILD>-linux64-lgpl-8.1.tar.xz`,
  check it with `sha256sum -c`, unpack it, and point `FASTWA_TEST_FFMPEG` at its `bin/ffmpeg`. The binary must run
  inside the gate container, so unpack it where the container can read it.
- Video conversion image: the ffmpeg stage builds for amd64 and arm64 and checks both sha256 sums. The amd64
  image's own ffmpeg converts a WebM under the seccomp filter and Landlock without a missing syscall or path,
  but no conversion has run inside a started container with its `/scratch` tmpfs and user `10001`. The arm64
  seccomp list is untested, since no arm64 host exists. A call outside the list kills ffmpeg and the send
  answers `422`, so a missing syscall shows as failed conversions, not as a hole.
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

- `fastwa-whatsapp` inbound media: a media message is committed with its outbox rows held, and the download
  runs on a spawned task after the library's hook returns. The task rewrites the held rows and releases them.
  A download that never ends holds that chat's webhooks, since a chat delivers in order, until the held-row sweep
  releases the row with `media` null, at most the download timeout plus 60 seconds after it was queued. A store error while releasing a row does the
  same. The held rows count in `fastwa_outbox_oldest_pending_seconds` while they wait.
- `fastwa-server` files: the token is bound to the session by an optional `session` query parameter on
  `GET /api/v1/files/{token}`: a different session is `404`. Wavely does not send it, so it sees every file with
  the admin key. A key limited to some sessions sees only the files of those sessions.
- `fastwa-whatsapp` inbound media: only image, video, audio and document messages are mapped. Stickers,
  locations, contacts and polls carry no `media`, and a media message missing its path, key or hashes is
  treated as having none.
- `fastwa-store` backup: the snapshot is staged as a file in the data directory before it streams, so
  a backup needs free disk equal to the database. `fastwa restore` needs the worker's environment
  (`FASTWA_API_KEY` included) because it reads the config.
- `fastwa-store` moves: `SessionBundle` zeroizes its key material when dropped, and so do the transfer
  key, the sealed bundle and its base64 text in the routes. The JSON body that carries `transferKey` to
  the caller and the body of an import are not wiped, since axum owns those buffers. The whole bundle is
  built in memory, so a session with a very large key table costs that much RAM twice. The export hold is a row in `meta`, so a
  session whose hold outlives its move (the caller died between export and confirm) needs an operator
  to call rollback with `confirmNotImported: true` or confirm. Pending webhook events of a confirmed session are dropped as delivered,
  like those of a deleted session.
- `fastwa-server` metrics: `/metrics` is open on its own port with no key, so the port must stay on the
  private overlay. `fastwa_outbox_pending` and `fastwa_outbox_oldest_pending_seconds` come from a map of pending
  rows held in memory, rebuilt from one query at start, so a scrape runs no query for them. The dead-letter
  count and the last-backup time still run a small query per scrape. `fastwa_webhook_dead_total` counts moves since the process started and
  restarts at 0, so alert on `fastwa_webhook_dead_letters`, the rows still held. The clock-drift alert
  compares the worker with the Prometheus server, so it is only as right as that server's clock.

- `fastwa-mcp` HTTP: the transport has no session id and no server-sent stream, and it answers one
  message per `POST`. Add them if a client needs notifications from the server.

- `fastwa-core` sessions: the logout code and the length of a temporary ban are not carried anywhere,
  because library text and numbers stay out of the reason; the operator reads the phone for them. `me`
  and `reason` are stored sealed and mirror the in-memory state, so `me` is only ever non-null in the store
  while the status is `WORKING`. A worker that starts sealed shows a `FAILED` session as `STOPPED` until
  `POST /api/v1/unseal`, because the reason cannot be read before that. WAHA's `me.lid` and `me.jid` are
  still not sent.
- `docs/api` parity: `tests/server/docs_parity.rs` checks that each route has a heading, a request, a
  `Response 2xx` and an errors table or line. It cannot check that the error list is complete; that stays
  a review item.

- `fuzz/`: the targets reach serde and the domain-type deserializers only. Validation inside handlers
  (session config, webhook URLs) needs an `AppState` and is not fuzzed, and query-string structs have
  no target. The nightly workflow has not run on GitHub yet; the same `cargo fuzz run` arguments ran
  locally for 60 seconds per target with no crash.
- `fastwa-server` files: a start that is sealed serves no file until `POST /api/v1/unseal`.
- Video conversion Landlock: the read-only path list in `sandbox.rs` comes from what the dynamic loader needs,
  not from a trace of a conversion. The ignored tests in `tests/media/convert.rs` passed on x86-64 against the
  image's ffmpeg on 2026-11-28 with no path added. Run them on arm64 too; a path that is missing shows as a
  failed conversion. The Landlock test in `tests/media/landlock.rs` enforced on the gate container's kernel
  (5.15, WSL2); it reports and passes where the kernel has no Landlock.

- Canary findings, 2026-11-28: a sealed worker stays down after any restart until the master key
  arrives, so the canary needs the unseal call after every restart.
- `fastwa-whatsapp` inbound media: an event held for a download when the worker stops is released with `media`
  `null` at the next start. The media keys live only in the download task, and the held row keeps just the
  event body, so the download cannot be run again. Keeping a sealed `MediaRef` with the held row would let the
  start re-run it after the session connects.

- Soak, 2026-11-28, RSS rule: after the Argon2 fix and `MALLOC_ARENA_MAX=2`, the 1 h run rose 5.5 MB (27.5%
  of a 22.7 MB base) in two steps between minutes 23 and 31 and then held 29.0 MB for 29 minutes, so the 10%
  rule fails on a flat series with a small base. Run the plan's 6 hour soak with the 1 hour warm-up before
  judging. If the step is the SQLite page cache filling as the database grows, set `cache_size` on the
  writer and the 4 readers and say so in `docs/operations.md`. The run did not prove the cause.
- Soak, 2026-11-28, coverage: the fake `Protocol` replaces whatsapp-rust, so the library's per-client caches
  are not measured. Read the per-session figure from the canary `fastwa1`. If the library's caches lead,
  open the shared-cache patch as its own plan. The fake never answers a send with an error, so the resend
  and unconfirmed paths are not soaked. The test samples process RSS, not the cgroup figure the memory
  budget is judged on.
- Wavely production, 2026-11-28: the nodes keep swap on (node-a and node-b use 1 to 1.5 GB of it, so
  `swapoff -a` could make the kernel kill production services), and `kernel.core_pattern` still pipes to
  apport. The workers set `PR_SET_DUMPABLE` to 0 and `ulimits core 0`, so apport gets no core from them, but
  a key page can reach swap. Turn swap off when the nodes get the memory, then set `core_pattern` to a plain
  file name through Swarm-Infrastructure's Ansible, not by hand. The stack has no process limit, see
  [security.md](security.md#container-flags).
- Phase 5, 2026-11-28: the owner skipped the 14-day Gate 4, because production WhatsApp held only
  dummy data. The canary ran for one day with no ban, loss or duplicate, so the per-session memory of the
  whatsapp-rust caches is still unmeasured. Read it from `/metrics` on `wavely_fastwa1` and
  `wavely_fastwa2` once they carry real numbers, and size the 384M limit from that. [Container size](configuration.md#container-size) states what the figures imply today: 82 sessions at 384 MiB, 1600 MiB for 300 sessions with video conversion. WAHA is retired in
  Wavely; `alerts-waha` stays on WAHA.
- `fastwa-store` scratch space: every connection sets `temp_store = MEMORY`, because the worker's root
  filesystem is read-only and SQLite's temporary files for a large delete had nowhere to go. A delete
  that touches many large rows now holds its statement journal in memory. `clear` of a session with
  tens of thousands of keys is the largest case; delete it in chunks if a drill shows the peak.
- Canary retired, 2026-11-28: its container ran v0.1.0, whose logout stopped the client before the
  unlink request, so the test number's linked device could not be removed from the worker. Its master
  key was never stored on the node, so the store cannot be opened again. Remove that device from the
  phone (Linked devices). The volume `fastwa1-data` on node-b is kept and holds only sealed rows.
- Image: the ffmpeg tarballs come from the FFmpeg-Builds release URL, pinned by checksum. A mirror
  as a release asset of this repository (with the LGPL source offer) would remove the dependency on a
  dated autobuild; the image build in `checks.yml` fails the day the URL does.
- Writer fairness: the store writer is one FIFO queue bounded by the callers that await it, so a
  session that floods inbound writes can queue ahead of another's. The webhook sender and the send
  buckets are per session; the writer is not. Add a per-session turn if a soak shows the delay.
- Nightly image drill: `drills image` runs in `checks.yml` on every code change; the soak and the
  crash drill run by hand ([drills.md](drills.md)) and are not scheduled.
- Client version: it is compiled in with whatsapp-rust. A setting that overrides it without a rebuild
  would shorten the answer to a retired version; there is none ([operations.md](operations.md#client-version-retired)).
- Spike S6, the live restore: [operations.md](operations.md#restore-from-a-backup) calls the restore
  unproven until a restored session sends a message a phone shows. Run S6 on a canary number, and if
  it shows reused message keys, advance the restored device's counters before its first send as the crash
  path does.
- Sandbox address-space limit: the 512 MiB `RLIMIT_AS` of the ffmpeg sandbox cut a 1080p conversion
  short with exit status 245 in two of two runs, passed at 640 MiB and failed again at 768 MiB, so
  the outcome is not monotonic in the limit. Find which allocation fails, then set the limit from
  the answer. The ignored tests convert a 321x241 clip and passed under 512 MiB on 2026-11-28.
- cgroup v1: `LinuxStats` reads cgroup v2 files and falls back to `/proc/meminfo`, which reports the
  host on a cgroup v1 kernel such as Docker Desktop's. Production's cgroup v2 is unaffected; a v1 host
  would see no memory limit and no high-water mark.

## From the second review (30 November 2026)

Each entry below was found by the converge sweep and is owed work, not a decision.

- Webhook due poll: `OUTBOX_DUE` groups every pending row by chat on each wake, and each finished delivery
  wakes the sender, so a long backlog costs one walk of the pending index per completion. The index
  `outbox_due` is written on every insert and update and no statement reads it. Coalesce the wakes
  (one poll per 25 to 50 ms), then use the index or drop it in the next migration. Measure `OUTBOX_DUE`
  against 72,000 pending rows first.
- Keyed sends make three or four serial writer jobs on the request path (cap reservation, ledger insert,
  settle, recent id). Fold the settle and the recent id into one job and the reservation into the insert.
- `WebhookSender` still needs a concrete `Store` for the target lookup and the file lifetime. A small core
  port for those two calls would let the delivery tests run on fakes alone, as `tests/webhooks/queue.rs`
  intends.
- `crates/fastwa-store/src/outbox.rs` holds pending accounting, commit preparation and the queue in 580
  lines. Split it into `outbox/pending.rs`, `commit.rs` and `queue.rs`.
- Thumbnail decode: `jpeg_thumbnail` may allocate 256 MiB per image job, up to 4 at once, while the
  container budget counts 4 MiB for media buffers. Gate the decode like the conversion lane, or lower the
  cap, then count it in `peak_bytes`. Measure one 40 megapixel decode first.
- Inbound media has no size ceiling: `Files::receive` downloads whatever length the message declares into
  the spool the sends share. Skip the download above a limit and deliver `media` null.
- The worker opens its listeners after migrations and the one-time `VACUUM`, so a slow upgrade answers
  nothing. The image's healthcheck has a 15 minute start period and the runbook says so; binding first and
  answering `/readyz` 503 `migrating` would remove the wait.
- The ureq client that carries media through a session's proxy resolves the proxy host without the
  address filter that the WebSocket dial has. A proxy name resolving to a loopback or metadata address
  can be reached by media traffic. Give that agent the same resolver.
- `presence.update` and `session.status` have no chat and share one ordered lane per session, so stale
  presence rows delay a status change after an outage, one token each. Settle stale presence before it
  takes a token, or give status its own lane.
- Alerts: `FastwaDown` reads `up{job="fastwa"}` and `FastwaSeriesMissing` uses a bare `absent()`, so with two
  workers a missing one pages nobody. There is no burn-rate alert for the 99 percent send objective, no
  series for a failed full integrity check, and no counter for ffmpeg outcomes. `promtool test rules` would
  hold them.
- Deadlines: `is_on_whatsapp`, `get_profile_picture`, presence subscribe, `pair_with_code`, the unlink
  call and the client shutdown have no `within` deadline of FastWA's own, and `stop` and `logout` run them
  under the session's lock. Wrap them once whatsapp-rust 0.7.0's own timeouts are read.
  The group, profile, contact, channel, status, label, poll, reaction, star and call-reject calls added
  with the group and directory routes have none either; only `send_content` carries `CALL_DEADLINE`.
  `sendPoll` takes no send token.
- Compatibility fixtures for `GET /api/v1/backup`, `POST /api/v1/send/media`, and the session export and
  import routes, in the form Wavely's Go client sends; and a check that every `FASTWA_*` name in the crates
  is in `docs/configuration.md`.
- Guards owed: a `commit-msg` check of the Conventional Commits format and the author; a scan that HTTP
  statuses are chosen only in `error.rs`; a plan test that names every index a statement must seek; the
  signal prefix statements moved into `statements.rs` so the plan test reads them.
- Small leaks and gaps, none urgent: the sender's per-session maps and the send buckets are not pruned
  when a session is deleted; the verified-key cache keeps a deleted session's name for 30 seconds; export
  `confirm` does not call `sessions.forget`; a compaction error is dropped without a log line;
  `Idempotency::pending` scans the ledger once at start; `inbound_files` has no index on `session`; the
  admin key rotation accepts a key with spaces that no header can carry; scoped keys have no expiry.
