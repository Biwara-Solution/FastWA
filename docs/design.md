# FastWA system design

Approved 27 November 2026. The plan that builds it is in [plan.md](plan.md).

FastWA replaces Wavely's WAHA workers with one Rust engine that speaks the same API, so 500 WhatsApp numbers fit in two 2 GiB workers, using about 2 GB, instead of 25 to 38 GB, without changing how Wavely's inbox, dispatch or ledger work.

## Goal and what counts as done

FastWA is a headless WhatsApp gateway: a Rust binary, built on [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), shipped as a Docker image on GHCR. It has no dashboard and no frontend. Wavely keeps owning tenants, conversations, the outbound ledger and media storage; FastWA owns the WhatsApp connections.

Done means all of these hold, measured, not estimated:

| Target | Value | How it is checked |
| --- | --- | --- |
| Wavely compatibility | every call in `internal/adapter/waha` and every webhook Wavely reads, unchanged | contract tests replay the adapter's fixtures |
| Idle memory per added connected session | 3 MB RSS or less, on top of the base | soak test, 300 sessions, 6 hours, heap profile attached |
| Worker base memory | 60 MB RSS or less, zero sessions | same soak |
| Sessions per worker | 300 in a 2 GiB container | same soak, no OOM, flat RSS after hour one |
| Restart of a full worker | no RSS spike above the cap; all 300 sessions back within 10 minutes | restart drill |
| Lost inbound messages | 0 across a kill -9 of the engine | crash drill |
| Duplicate outbound sends | 0 for a retried request | idempotency test |
| Largest media file | Wavely's 25 MB cap, sent with flat memory and never written to disk in plaintext | 25 MB send under a 64 MB memory delta |
| Image | multi-arch, signed, scanned, pullable by digest | release workflow |

Out of scope: groups management, channels, status posts, labels and calls. Wavely drops group events today, so FastWA forwards none of them. WhatsApp's official Cloud API is also out of scope.

## Architecture

Wavely stays the only thing tenants touch; FastWA workers sit on a private network and are the only part that talks to WhatsApp.

```mermaid
flowchart LR
  subgraph Wavely
    api[Wavely api] --> ch[cmd/channels]
    ch --> sw[SeaweedFS: media, worker backups]
  end
  subgraph wa-workers network
    w1[FastWA worker 1: 300 sessions, 2 GiB]
    w2[FastWA worker 2]
    mcp[fastwa-mcp]
  end
  ch -- calls --> w1
  w1 -- signed webhooks --> ch
  ch -- calls --> w2
  w1 --> px[Proxies, one per number] --> wa[WhatsApp]
  w2 --> px
  agent[AI agent] -- MCP --> mcp -- v2, scoped key --> w2
```

`cmd/channels` calls a worker with its API key and gets HMAC-signed webhooks back; each session reaches WhatsApp through its own proxy; Wavely pulls media and encrypted backups into SeaweedFS; the MCP server reaches a worker only through the v2 API with a scoped key.

## Engine internals

One process holds every session on a single Tokio runtime; no session gets its own thread, runtime or connection pool. Each feature is one module that depends on traits, not on whatsapp-rust or SQLite directly, so the protocol library and the store can be swapped and faked in tests.

| Module | Owns | Depends on |
| --- | --- | --- |
| `sessions` | create, start, stop, restart, logout, delete; the session state machine; the start limiter | `Protocol`, `SessionStore` |
| `pairing` | QR code and pair-code login | `Protocol` |
| `messages` | send text and media, seen, typing, edit, delete, recent history | `Protocol`, `MessageStore`, `Idempotency` |
| `media` | spool to disk, sniff type, convert video, encrypt and upload, serve received files with a TTL | `Spool`, `Converter` |
| `contacts` | number check, profile picture, LID lookup | `Protocol` |
| `presence` | subscribe and read presence | `Protocol` |
| `events` | turn protocol events into WAHA-shaped events, write them to the outbox | `Outbox` |
| `webhooks` | sign and deliver outbox events, retry with backoff | `Outbox`, HTTP client |
| `capacity` | memory watermarks, accept or refuse new sessions, report load | process stats |
| `http` | axum routes, auth, limits, error mapping | every module above |
| `store` | SQLite: session keys, outbox, idempotency, recent message ids, API keys | none |

### Session lifecycle

1. `STOPPED`: the row and its keys exist on disk; nothing is in memory.
2. `STARTING`: waits for a slot in the start limiter (8 handshakes at once by default), then opens the WebSocket. If neither a QR code nor a connection arrives within 60 seconds (`FASTWA_START_DEADLINE_SECONDS`), the session goes to `FAILED` with reason `start_failed` and retries with backoff.
3. `SCAN_QR_CODE`: not paired yet; QR or pair code is served until it expires.
4. `WORKING`: connected; inbound events flow to the outbox.
5. `FAILED`: the connection dropped; reconnects with jittered backoff from 2 s up to 5 min, through the same limiter. The backoff starts over only after a connection has stayed up for 60 seconds, so a link that drops at once keeps backing off.
6. A logout from the phone, a ban, or the same account logging in somewhere else (`stream_replaced`) moves it to `FAILED` with a reason and stops reconnecting. Each state change writes the status, the identity, the reason and the `session.status` event in one commit, under a lock of that session alone.
7. A graceful shutdown closes the sockets and keeps the stored status. At the next start `WORKING` and `STARTING` rows start again; a `SCAN_QR_CODE` row becomes `STOPPED`, because its QR code has expired. Only the stop route stores `STOPPED`.

The status names match WAHA's, so Wavely's `session.status` handling needs no change.

### Memory model

- **One shared budget, not per-session caches.** Signal sessions, sender keys, contact and device lists live in SQLite. Memory holds an LRU with one byte budget for the whole worker (8% of the container limit, between 8 and 64 MB; only the kinds read on the hot path are cached on write). A quiet session costs its socket, its noise state and a few small structs.
- **No history sync.** The engine asks WhatsApp for no history and drops any it sends. Wavely never reads it.
- **Small connection buffers.** WebSocket read and write buffers of 16 KB instead of the usual 128 KB defaults, and rustls buffers capped to match. WhatsApp frames are small; a large frame is read in more steps, not refused.
- **Only the features Wavely uses.** whatsapp-rust is built with default features off and only messaging, media, presence and SQLite storage turned on; no calls, newsletters or status code is compiled in.
- **Bounded everything.** Every channel and queue has a fixed capacity; a full queue spills to SQLite or applies backpressure, never grows. The one exception is the store writer's queue, which is bounded by the callers that await it (R15).
- **Allocator.** glibc malloc with `MALLOC_ARENA_MAX=2`, which the image sets. The soak chose it: with the default arenas the process grew about 34 MB a minute, with two it held flat (see [operations.md](operations.md#soak)). mimalloc was the first choice and is not used; changing the allocator voids those soak numbers.
- **Disk, not RAM, for bytes.** Media is streamed through 64 KB buffers to an encrypted spool file; no file is held whole in memory.
- **Measure, then cut.** The soak test runs with a heap profiler and reports bytes per session by owner. If whatsapp-rust's per-client caches are the largest share, they move into the worker's shared budget through a patch sent upstream, which takes a session from about 3 MB to about 1 to 2 MB. If they are not, nothing more is done: the rest is not worth a fork.

## API surface

FastWA serves two sets of routes on port 3000: the WAHA subset Wavely calls today, byte-compatible, and a small native `v2` set for what WAHA cannot do safely. Nothing outside these is built.

### WAHA-compatible (v1)

| Group | Routes |
| --- | --- |
| Server | `GET /ping`, `GET /api/server/version` |
| Sessions | `POST /api/sessions`, `GET /api/sessions`, `GET`/`PUT`/`DELETE /api/sessions/{name}`, `POST /api/sessions/{name}/start`, `/stop`, `/restart`, `/logout`, `GET /api/sessions/{name}/capping` |
| Pairing | `GET /api/{session}/auth/qr`, `POST /api/{session}/auth/request-code` |
| Send | `POST /api/sendText`, `/sendImage`, `/sendVideo`, `/sendVoice`, `/sendFile`, `/sendSeen`, `/startTyping`, `/stopTyping` |
| Messages | `GET /api/{session}/chats/{chat}/messages`, `PUT` and `DELETE /api/{session}/chats/{chat}/messages/{id}` |
| Contacts | `GET /api/contacts/check-exists`, `GET /api/contacts/profile-picture`, `GET /api/{session}/lids/{id}` |
| Presence | `POST /api/{session}/presence/{chat}/subscribe`, `GET /api/{session}/presence/{chat}` |
| Files | `GET /api/files/{file}` |

Webhook events sent: `message`, `message.any`, `message.ack`, `message.edited`, `message.revoked`, `message.reaction`, `presence.update`, `session.status`. Group, channel and broadcast chats are filtered out at the source.

`/api/server/version` answers `{"version": "2026.11.0", "engine": "FASTWA", "tier": "CORE"}` plus a `features` list, so Wavely can tell FastWA from WAHA and pass its version check.

### Native (v2)

| Route | Why it exists |
| --- | --- |
| `POST /api/v2/send/media` | multipart upload streamed to the encrypted spool; replaces base64-in-JSON for large files |
| `GET /api/v2/sends/{key}` | the outcome of a send by its idempotency key: `sent` with the message id, `failed`, or `unknown` |
| `GET /api/v2/server/load` | sessions by status, RSS, disk and memory budget used, `accepting` true or false |
| `POST /api/v2/unseal` | delivers the master key to a worker that started sealed; nothing else works until it is called |
| `GET /api/v2/backup` | streams an encrypted snapshot; needs the scope `backup:export`; every call is audited |
| `POST /api/v2/sessions/{name}/export`, `POST /api/v2/sessions/import` | moves one number between two FastWA workers without a new QR scan |
| `GET /api/v2/webhooks/dead`, `POST /api/v2/webhooks/dead/replay` | lists and replays dead-lettered events |
| `GET /healthz`, `GET /readyz` | liveness, and readiness that turns false while sealed, draining, or over the memory or disk high-water mark |
| `GET /metrics` | Prometheus, on a separate port (9090) |
| `/api/v2/keys` | scoped API keys for the MCP server and standalone use; create, rotate, revoke |

Every v1 send also accepts an `Idempotency-Key` header. Wavely sends it; WAHA ignores it, so the same Wavely code works against both.

## Delivery guarantees

Every outbound message is sent at most once, and every inbound message reaches Wavely at least once, across crashes, restarts and network cuts. Wavely already dedupes inbound by message id and never resends an `unconfirmed` row; FastWA adds the two pieces WAHA lacks.

### Outbound: at most once, with a way to find out

1. Wavely sends with `Idempotency-Key: <channel_outbound id>:<attempt fence>`.
2. FastWA writes the key as `pending` in SQLite before anything leaves for WhatsApp.
3. After WhatsApp acknowledges, the row becomes `sent` with the message id; on a refusal, `failed` with the code.
4. The same key again returns the stored result and sends nothing. A key still `pending` answers 409.
5. When Wavely's call times out, `wa-unconfirmed-resolve` asks `GET /api/v2/sends/{key}` and settles the row `sent` or `failed` for certain, instead of guessing from the phone.

The WhatsApp message id is generated and stored with the pending row, so a row still pending after a crash is marked `unknown` at the next start, and sent once more under its own id only with `FASTWA_RESEND_PENDING=true`, which stays off until spike S8 passes. Keys live 7 days, then a sweep deletes them.

### Inbound: at least once, in order per chat

1. whatsapp-rust decrypts a message and hands the event to `events`.
2. `events` writes it to the outbox table in the same SQLite transaction that saves the updated Signal state, then returns. Only then does the library send WhatsApp the delivery receipt. A crash before that commit means WhatsApp resends the message; a crash after it means the outbox still holds it.
3. `webhooks` delivers outbox rows oldest first, one chat at a time in order, many chats in parallel (32 in flight per worker).
4. A 2xx from Wavely deletes the row. A timeout, a 5xx or a 429 retries at 1 s, 5 s, 30 s, 2 min, then every 5 min for 24 hours, with jitter, and every attempt is stamped and signed afresh. Any other 4xx moves the row to the dead-letter table at once.
5. After 24 hours the row moves to a dead-letter table, `fastwa_webhook_dead_total` counts it, and `/readyz` stays green. An operator can replay it with one call.

The outbox is on disk, so a Wavely outage of an hour costs disk, not memory. A per-worker cap (1 GB of outbox) stops a runaway; past it, new events are still written and the oldest delivered ones are compacted first.

### Session keys survive a lost disk

Losing a worker's volume would force every number on it to scan the QR again, which is the worst outage a SaaS customer sees. So the keys are written durably and backed up off the worker.

- **Durable writes.** SQLite runs in WAL mode with `synchronous=FULL` for keys, the outbox and idempotency rows, so a power cut loses nothing that was acknowledged. Integrity is checked at every start; a corrupt file stops the worker with a clear error instead of starting sessions on bad keys.
- **Backups pulled by Wavely.** After every pairing, and every hour, `cmd/channels` calls `GET /api/v2/backup`, which streams a consistent SQLite snapshot made with the online backup API. The snapshot is already encrypted under the worker's data key; Wavely stores it in SeaweedFS, keeps 7 days, and after a number is removed takes a fresh snapshot and deletes the older ones. The worker never holds storage credentials.
- **Restore.** A new worker started with the same `FASTWA_MASTER_KEY` and a snapshot restores every session that was paired before the snapshot. A message that no longer decrypts against the older snapshot is recovered through WhatsApp's retry receipts, which spike S6 confirms.
- **Drill.** A monthly drill deletes a test worker's volume, restores it from the last snapshot and checks that its sessions reconnect without a new QR scan.

### Chat content safety

- Messages are end-to-end encrypted by the Signal protocol inside whatsapp-rust; FastWA never weakens or logs it.
- Message bodies, captions and phone numbers never appear in logs or metrics. Logs carry session name, message id and a hashed chat id.
- Every webhook is HMAC-SHA512 signed over the body, which carries its own timestamp; Wavely already rejects stale ones by `MaxAge`.
- The outbox is encrypted at rest (Security, below) and each row is deleted on delivery. No message text is kept after that: only ids and times, for 7 days.

## Large media

A 25 MB video costs FastWA about 1 MB of RAM to send and Wavely about the same, because the bytes go storage to disk to WhatsApp in 64 KB pieces and are never held whole. Today the same send holds roughly 60 to 90 MB per concurrent file across Wavely and WAHA: the bytes, their base64 copy and the JSON around them.

### Sending

1. Wavely's dispatcher opens the attachment from SeaweedFS as a stream and reads its size from the attachment row. New uploads also record their SHA-256 there (W3); older rows have none.
2. The adapter posts `multipart/form-data` to `POST /api/v2/send/media` with `Content-Length` set: a JSON part with session, chat, caption, kind and size, then exactly one file part streamed through an `io.Pipe`, then a digest part with the SHA-256 Wavely computed while streaming.
3. FastWA checks the JSON part and the declared size against the key's limit before it reads a single file byte, and refuses with 413 or 422 at once.
4. It streams the file part into the spool, encrypted as it is written (below), hashing the plaintext on the way, and stops with 413 the moment more bytes arrive than were declared.
5. It compares its hash with the digest part and refuses with 422 on a mismatch, so a file corrupted in transit is never sent. Wavely, for its part, refuses to send a file whose streamed hash differs from the one stored at upload, which catches a file changed in storage.
6. It sniffs the real type from the first bytes and refuses a type outside the kind's allowlist (an `.exe` sent as an image, a script sent as a document).
7. A video that is not playable MP4 goes through the sandboxed converter (below).
8. The engine produces WhatsApp's media encryption (a fresh random media key, AES-256-CBC, HMAC-SHA256, and the file and encrypted-file hashes) streaming from the spool, uploads it in chunks over TLS to WhatsApp's media host, and resumes a dropped chunk instead of starting again.
9. It sends the media message, records the outcome under the idempotency key, and deletes the spool files and their keys.

At most 4 media jobs run per worker at once; the fifth waits in a queue of 64, and the 65th gets 429 so Wavely's dispatcher retries later. The spool directory has a hard quota (2 GB per worker); a full spool refuses new jobs with 503 rather than filling the disk.

### Keeping large files secure

A large file is the easiest way to attack or overload a gateway, so each step has its own guard.

| Threat | Guard |
| --- | --- |
| Plaintext left on disk | spool files are encrypted with AES-256-GCM in 64 KB chunks (the STREAM construction), under a random key made for that one job and held only in memory; a crash leaves ciphertext whose key is gone, and a startup sweep deletes it |
| File swapped or corrupted between Wavely and WhatsApp | SHA-256 checked twice before the upload, against the hash stored at upload in Wavely and the hash streamed to FastWA; WhatsApp's own encrypted-file hash and HMAC let the recipient's phone reject any change after that |
| Malicious video aimed at ffmpeg | ffmpeg runs as a separate child process with its own seccomp filter, no network, `-protocol_whitelist file`, a short list of allowed input formats, 512 MB memory and 120 s CPU limits, reading and writing only an in-memory scratch directory capped at 128 MB, one conversion at a time |
| Decompression bomb in an image | thumbnails are made in Rust with the `image` crate, which is memory-safe, with a 40-megapixel ceiling checked from the header before decoding |
| Slow upload holding a slot (slowloris) | a minimum transfer rate of 64 KB/s after 10 s and a total deadline of 5 minutes per request; a slower request is cut and its spool deleted |
| Many large uploads at once | 4 media jobs per worker, a queue of 64, 429 past it, and a 2 GB spool quota per worker answered with 503 when full |
| Malformed multipart | one JSON part and one file part only, 8 KB of part headers, no nested parts; anything else is refused with 400 before the body is read |
| File names leaking personal data | names are kept only in the message sent to WhatsApp; logs and metrics carry the size, the type and a hash |
| A received file read by the wrong caller | served only with the worker key, by a 128-bit token bound to its session, decrypted as it streams, and deleted after its TTL |
| Tampered received file | the engine checks WhatsApp's HMAC and SHA-256 while downloading and drops a file that fails, before Wavely ever sees it |

### Receiving

WAHA's flow stays: the webhook carries `media.url`, and Wavely downloads it from `GET /api/files/{token}` into its own spool and SeaweedFS. FastWA downloads the file from WhatsApp, verifies and decrypts it as it streams, writes it to the encrypted spool, and deletes it after `WHATSAPP_FILES_LIFETIME` (600 s in Wavely). Wavely's existing size cap, sniffing and retry loop are unchanged.

Wavely keeps the base64 routes for WAHA workers and picks the v2 route only when `/api/server/version` lists the `media.stream` feature.

## Security

A FastWA worker is reachable only from `cmd/channels` on the private `wa-workers` network, holds no tenant data beyond what is in flight, and keeps the WhatsApp keys it does hold encrypted on disk.

| Layer | Control |
| --- | --- |
| Network | no published port in production; `wa-workers` is an encrypted Swarm overlay; webhooks go only to the one URL set at session create, checked against an allowlist (`FASTWA_WEBHOOK_ALLOW`), so a session config cannot point the engine at another host |
| Authentication | `X-Api-Key` compared in constant time against a keyed hash held in memory, with an Argon2id hash of the worker key stored; the plain key exists only in Wavely, sealed under the platform key as today |
| Authorization | the worker key is admin; v2 scoped keys carry scopes (`sessions:read`, `messages:send`, …) and a session list, stored hashed |
| Keys at rest | Signal keys, outbox and message ids encrypted with AES-256-GCM under a data key; the data key is wrapped by `FASTWA_MASTER_KEY`, which Wavely generates per worker, seals like the API key and sends to the worker after it starts; the worker holds it in memory only |
| Webhook integrity | HMAC-SHA512 over the body, per-session key from Wavely, plus `X-Webhook-Request-Id` and `X-Webhook-Timestamp` |
| Input | body caps (1 MB JSON, 25 MB media, configurable), JSON depth limit, strict schemas that reject unknown fields on v2, chat id and session name validated by pattern, path traversal impossible because files are served by token, not by name |
| SSRF | the engine never fetches a URL a request supplies; media arrives as a stream. The only outbound calls are WhatsApp, the webhook URL and an optional proxy |
| Abuse | per-key rate limits; a per-(key, session) send bucket as a backstop to Wavely's dispatcher (`FASTWA_SEND_RATE_PER_SECOND` and `FASTWA_SEND_BURST`); 463 and 475 from WhatsApp surface unchanged |
| Container | non-root user 10001, read-only root filesystem, `/data` the only writable volume, `cap_drop: ALL`, `no-new-privileges`, PID limit 256, default seccomp, memory limit set by the provisioner |
| Code | Rust with `#![forbid(unsafe_code)]` in every FastWA crate, `cargo deny` for licences and advisories, `cargo deny` for advisories in CI, fuzz targets for every request decoder |
| Supply chain | pinned base image by digest, SBOM and SLSA provenance attached, image signed with cosign keyless, Trivy scan blocks a release on HIGH or CRITICAL |
| Logs | JSON; no bodies, captions, phone numbers, keys or tokens; chat ids hashed; request id on every line |

mTLS between `cmd/channels` and workers is left out of the first release: the encrypted overlay, the API key and signed webhooks cover the same threats on a network only Wavely joins. It is the first item if a worker ever runs on a host Wavely does not control.

## Memory budget and capacity

Two FastWA workers of 2 GiB carry 500 sessions with about 1.5 to 2 GB actually in use; today's layout needs 25 WAHA workers and 25 to 38 GB. The FastWA figures are targets that the soak test must prove before Wavely raises a worker's capacity.

| Layout for 500 sessions | Workers | Memory per worker | Total reserved | Expected in use |
| --- | --- | --- | --- | --- |
| WAHA GOWS today (20 sessions, 1 GiB) | 25 | 1 GiB, likely too small | 25 GB | 25 GB or more |
| WAHA GOWS sized safely (20 sessions, 1.5 GiB) | 25 | 1.5 GiB | 38 GB | about 37 GB |
| FastWA (300 sessions, 2 GiB) | 2 | 2 GiB | 4 GB | about 1.5 to 2 GB |

A 2 GiB FastWA worker at 300 sessions breaks down as a 24 MB process (measured in the soak), 300 × 3 MB sessions (the design's figure, not yet measured for the library), a 64 MB key cache and 4 MB of media buffers: about 1 GB in use, and 1 GB left for reconnect bursts, one video conversion and fragmentation. [Container size](configuration.md#container-size) holds the limits this gives. Two workers is the minimum, so one crash never takes every number offline; a third is added at 600 sessions.

### Keeping idle flat and restarts calm

- **High-water mark.** At 80% of the container limit the worker stops accepting new sessions: `/api/v2/server/load` answers `accepting: false` and `POST /api/sessions` answers 503. Running sessions are untouched.
- **Start limiter.** At most 8 handshakes at once, so a restart of 300 sessions spreads over a few minutes instead of a spike.
- **Jitter.** Reconnects use full jitter, so a WhatsApp blip does not make every session retry in the same second.
- **Graceful shutdown.** SIGTERM stops new work, drains connections, closes the sessions' sockets cleanly, then exits within Wavely's 45 s grace.
- **Offline flood control.** After a restart WhatsApp delivers queued messages in bursts; the outbox absorbs them on disk and the webhook sender keeps its 32-in-flight cap, so neither side's memory jumps.

## Changes to Wavely

Thirteen changes, each small and each safe to ship before FastWA exists, because every one falls back to today's behaviour when the worker is WAHA.

| # | Change | Where | Falls back to |
| --- | --- | --- | --- |
| W1 | `FASTWA` engine value; a version floor per engine; capacity and worker memory defaults per engine (FastWA: 300 sessions, 2 GiB) | migration, `domain/whatsapp/engine.go`, `server.go`, `probe.go`, `platform/config/whatsapp.go` | WAHA values unchanged |
| W2 | `fastwa1` and `fastwa2` as fixed services in `deploy/wavely-stack.yml`: image pinned by digest, read-only rootfs, `cap_drop: ALL`, `no-new-privileges`, PID limit, no core dumps, swap off, spread across nodes; the provisioner builds the same spec where it is enabled | `deploy/wavely-stack.yml`, `compose/whatsapp.yml`, `gateway/provision.go`, `adapter/dockerapi/spec.go` | WAHA services start as today |
| W3 | streamed media send to `/api/v2/send/media` from a SeaweedFS reader through `io.Pipe`, hashing as it streams; new attachments record their SHA-256 at upload and a send refuses a file whose hash changed | `adapter/waha/send.go`, the dispatcher's file open, one column on `attachments` | base64 JSON when `media.stream` is absent |
| W4 | `Idempotency-Key` on every send; `wa-unconfirmed-resolve` settles a FastWA row through `/api/v2/sends/{key}` only | `adapter/waha/send.go`, `usecase/whatsapp/dispatch` | the phone-history check it runs today |
| W5 | placement skips a worker whose load says `accepting: false`; the probe stores load beside health | `gateway/probe.go`, `gateway/placement.go`, one column on `wa_servers` | count-based placement |
| W6 | inbound intake accepts `engine: "FASTWA"` in the envelope | `adapter/waha/webhook*.go` | no change for WAHA |
| W7 | a proxy per number: proxy fields on `wa_links`, sealed like the server's, passed in the session config; the server's proxy stays the default | migration, `gateway/session_config.go`, `adapter/waha/sessions.go` | the server-wide proxy |
| W8 | a `wa-backup` loop pulls each FastWA worker's encrypted snapshot after every pairing and every hour, keeps 7 days in SeaweedFS, and after a number is removed takes a fresh snapshot and deletes that worker's older ones; a restore command for operators | `cmd/channels/loops.go`, a new `gateway/backup.go` | no backups, as with WAHA today |
| W9 | the webhook freshness check reads `sentAt` when the envelope has it, and keeps `timestamp` as the event time | `adapter/http/intake/webhook.go` | `timestamp`, as today |
| W10 | a master key per FastWA worker, generated and sealed under the platform key; the probe loop unseals any worker that reports `sealed` | migration on `wa_servers`, `gateway/probe.go`, `gateway/secrets.go` | not used for WAHA |
| W11 | an operator action that moves a number between two FastWA workers: export, import, repoint the link, under the placement lock, audited | a new `gateway/move.go`, one admin route | not offered for WAHA |
| W12 | the session failure reason `proxy_unreachable` shown on the number and raised as a hint to open dashboards | `gateway/status.go`, `gateway/hints.go`, the numbers page | no change for WAHA |
| W13 | a CI job runs the WhatsApp checks in `infra/checks` against the FastWA image as well as the stub | `.github/workflows/checks.yml` | the stub only |

### Why Wavely itself needs little else

- `cmd/channels` already spreads recovery with `spreadFor`, leases every loop, spools inbound media to disk and dedupes by message id.
- Fewer, larger workers mean fewer probe, reconcile and adopt calls: 2 workers instead of 25 cuts that traffic by 92%.
- `WA_POOL_WORKER_CAP` (8) stops being a limit: one pool of 8 FastWA workers holds 2,400 sessions.

One setting moves: `channels` memory goes from 320 MB to 384 MB, for the streaming buffers and the larger webhook rate per worker. The soak test confirms or drops it.

## MCP server

`fastwa-mcp` is a second, small binary in the same image that lets an AI agent pair a number, send messages and read status through FastWA's API, with a scoped key and nothing more. It holds no state and no WhatsApp connection of its own.

- **Transports:** stdio for a local agent, Streamable HTTP for a remote one, behind the same bearer key.
- **Auth:** a v2 scoped key. The server lists only the tools that key's scopes allow, so a `messages:send` key never sees `delete_session`.
- **Tools:** `list_sessions`, `get_session`, `get_qr`, `request_pair_code`, `check_number`, `send_text`, `send_media` (file path or base64, capped at the key's size limit), `mark_seen`, `get_messages`, `get_send_status`, and, for admin keys only, `start_session`, `stop_session`, `logout_session`, `delete_session`.
- **Guards:** destructive tools require `confirm: true` in the call; every tool call is rate-limited by the key and logged with its tool and outcome; message bodies are never logged.
- **Results:** structured JSON with the same field names as the HTTP API, plus a one-line text summary for agents that read text.

In Wavely's SaaS the tenants never reach a worker directly, so there this MCP is for operators and for FastWA used on its own. A tenant-facing MCP belongs on Wavely's platform API, where tenancy, budgets and the outbound ledger already apply (decision D3 below).

## Repository, code standards, tests and docs

FastWA lives in [Biwara-Solution/FastWA](https://github.com/Biwara-Solution/FastWA) as a Cargo workspace of five crates, with all tests in one separate crate, foldered by feature. WAHA's source (Apache-2.0) is a reference for request, response and event shapes only; no code is copied, and the README credits it.

```
FastWA/
  crates/
    fastwa-core/       domain types, port traits, use cases: sessions, pairing, messages, media, contacts, presence, events, capacity
    fastwa-store/      SQLite (WAL) for keys, outbox, idempotency, recent messages, API keys; AES-256-GCM at rest
    fastwa-whatsapp/   the Protocol port implemented on whatsapp-rust
    fastwa-server/     the fastwa binary: axum routes (v1, v2), auth, webhooks, spool, ffmpeg, config, shutdown
    fastwa-mcp/        the fastwa-mcp binary
  tests/
    support/           fake Protocol, fake clock, a webhook sink, fixtures
    compat/            Wavely's adapter fixtures replayed against v1
    sessions/  pairing/  sending/  messages/  media/  contacts/  presence/  webhooks/  security/  mcp/
    drills/            crash, restart and soak runs, ignored by default, run by hand
  docs/
    api/               one page per API group
    mcp.md  operations.md  security.md  configuration.md
  CLAUDE.md  README.md  Dockerfile  deny.toml
```

### Code rules (written into FastWA's CLAUDE.md)

- **SOLID by ports.** Use cases in `fastwa-core` depend on traits (`Protocol`, `SessionStore`, `Outbox`, `Idempotency`, `Spool`, `Converter`, `Clock`); adapters implement them; `fastwa-server` wires them in one place. One module per feature, one reason to change each.
- **ponytail** at its default level on every code edit: the smallest change that fully solves the task, no speculative abstraction, no dependency where the standard library or an existing crate covers it.
- **antislop** for code hygiene and every piece of prose: README, docs, error messages, commit messages.
- **No comments**, the same rule as Wavely: names carry intent; a non-obvious reason goes in `docs/`. A deferred shortcut goes in `docs/open-work.md`, never in the source.
- **Errors:** `thiserror` types per module, mapped to HTTP status in one place; no `unwrap` or `expect` outside tests; `#![forbid(unsafe_code)]`.
- **Gates on every commit:** `cargo fmt --check`, `cargo clippy --all-targets --all-features --locked -- -D warnings -W clippy::pedantic`, `cargo test --locked`, `cargo deny check`.

### Tests

Each feature folder tests its use cases through the public API with the fake Protocol, so tests run in seconds with no WhatsApp account. `compat/` is the contract: it loads the request and response fixtures from Wavely's `internal/adapter/waha/*_test.go` and fails on any byte that differs. `drills/` runs the real binary in Docker for the crash, restart and 300-session soak targets.

### Docs

One page per API group: server, sessions, pairing, sending, messages, media, contacts, presence, webhooks, keys. Each route shows its purpose in one line, a request, a success response, and every error status with when it happens. Pages are checked against the router in a test, so a route without a page fails the build. Prose goes through antislop.

### Commits

One commit per plan task, Conventional Commits (`feat(sessions): start limiter`), authored by you alone, with no co-author line, no session link and no generated-by line, in commits and in PR descriptions.

## Build, image and release

A tag `v1.2.3` on FastWA's main branch produces `ghcr.io/biwara-solution/fastwa:1.2.3` for amd64 and arm64, signed and scanned; Wavely pins it by digest.

- **Dockerfile:** a multi-stage build. `cargo-chef` on the pinned Rust slim image caches dependencies and builds both binaries in release mode with LTO and one codegen unit. The runtime stage is `debian:bookworm-slim` pinned by digest, with only CA certificates, tini and a static ffmpeg build, running as user 10001. Expected image size is about 90 MB, most of it ffmpeg.
- **Entrypoint:** `fastwa` by default; `fastwa-mcp` is a second command in the same image.
- **CI on every pull request and push to main or development:** fmt, clippy with all features, tests, a fuzz check, `cargo deny` (which reads the advisory database) and a Docker build without push followed by the image drill, every cargo command with `--locked`. Docs and deploy files do not skip it: the parity tests read them.
- **Release workflow on a tag:** build both architectures with Buildx, push to GHCR with the version tag and the digest, attach an SBOM and SLSA provenance, sign with cosign keyless through GitHub's OIDC, scan the pushed digest with Trivy and fail on HIGH or CRITICAL before the version tag exists.
- **Nightly:** the fuzz targets, only when `crates/` or `fuzz/` changed in the last day. The drills are run by hand ([drills.md](drills.md)); a nightly run of the image drill beside the soak is tracked in [open-work.md](open-work.md).
- **Visibility:** the package stays private to the Biwara-Solution organization. Wavely's hosts pull with a read-only token (`read:packages`); public later is one setting. Wavely's own images come from the same organisation on GHCR, so a host that already pulls those needs no new login for FastWA.

Wavely's watchtower label stays off for FastWA workers: an engine upgrade is a deliberate change of `WA_FASTWA_IMAGE`'s digest, rolled worker by worker.

## Rollout and migration

No customer number moves to FastWA until a two-week canary on test numbers passes; until then WAHA stays Wavely's default engine.

| Phase | Work | Gate |
| --- | --- | --- |
| 0 Spikes | S1 to S9 in throwaway programs | every spike passes, or the design is amended first |
| 1 Engine core | sessions, pairing, text sends, outbox, webhooks, v1 API | compat tests green; crash drill loses nothing |
| 2 Media, security, release | streamed media, encryption at rest, backups, MCP, docs | 25 MB send with flat memory; signed image, Trivy clean |
| 3 Wavely changes | W1 to W13, each falling back to WAHA behaviour | Wavely tests green; WAHA still the default engine |
| 4 Canary | one FastWA worker, test numbers only, two weeks | 300-session soak stays flat; no bans, no lost messages |
| 5 Rollout | new numbers on FastWA; WAHA drains as customers re-pair | the last WAHA worker is removed |

Sessions cannot move between engines, so an existing number moves only when its customer re-pairs; new numbers are placed on FastWA from phase 5. Each phase ends at its gate, and a failed gate stops the next phase rather than being waived.

## Risks and phase-0 spikes

The design rests on nine things about whatsapp-rust that its docs do not confirm. Phase 0 tests each one in a throwaway program before any FastWA code is written; a spike that fails changes the design here before the plan is written.

| # | Assumption | Spike | If it fails |
| --- | --- | --- | --- |
| S1 | the library lets the event handler finish before it sends the delivery receipt | pair a test number, kill the process inside the handler, check WhatsApp resends | write events to the outbox from a store hook instead, or patch upstream |
| S2 | history sync can be turned off or dropped without holding it in memory | pair an account with years of chats, watch RSS | stream and discard it in a custom handler |
| S3 | the storage backend trait allows our own encrypted SQLite store | implement the trait over `fastwa-store` | encrypt the library's SQLite file with SQLCipher |
| S4 | media upload and download accept a stream or file, not a whole `Vec<u8>` | upload and download a 25 MB file, watch RSS | implement both with the library's crypto helpers, or patch upstream |
| S5 | the transport can go through a SOCKS5 or HTTP proxy chosen per session, with DNS resolved by the proxy | connect two sessions through two proxies, capture DNS on the host | a custom transport, which the library's design allows |
| S6 | a session restored from an hour-old snapshot reconnects and recovers messages through retry receipts | restore a test worker, send messages from a phone, check none are lost | shorten the backup interval, and treat a restore as last resort |
| S7 | WebSocket and TLS buffer sizes can be set through the transport | set 16 KB buffers, measure RSS per session at 300 sessions | a custom transport over `tokio-tungstenite` with our own config |
| S8 | a message resent under the same id is shown once by the recipient | send, kill before the answer, resend the same id, check the phone | no automatic resend: a `pending` row turns `unknown` at restart and Wavely's operator retry decides |
| S9 | one session's keys exported from a worker work on another without a new QR scan | export, stop, import on a second worker, send and receive | moves stay whole-worker through backup and restore |

Two risks no spike removes:

- **Library maturity.** whatsapp-rust is at 0.7 with breaking changes between minors. FastWA pins an exact version, and `fastwa-whatsapp` is the only crate that imports it, so an upgrade touches one crate.
- **Account bans.** A different library does not change WhatsApp's ban behaviour, and a new client fingerprint could draw attention. The first numbers on FastWA are test numbers for two weeks.

## Problems found in review and how each is solved

The review found 28 problems. Each has one fix below, the sections above already reflect them, and the eight marked *decided* were chosen by you on 27 November 2026.

### Gaps in the first draft

| # | Problem | Fix |
| --- | --- | --- |
| R1 | Production has provisioning switched off (`DOCKER_PROXY_URL` is empty in `wavely-stack.yml`), so hardening designed only for the provisioner would never apply | *Decided:* `fastwa1` and `fastwa2` are fixed services in the stack file with the full hardening; the provisioner uses the same spec where it is on (W2) |
| R2 | ffmpeg needs a readable file, which contradicts "no plaintext on disk" | *Decided:* conversion runs on an in-memory scratch directory (tmpfs, 128 MB cap), one video at a time, inside the sandbox. This settles D1 |
| R3 | Wavely refuses a webhook older than 10 minutes (`WA_WEBHOOK_MAX_AGE`), so an event retried after a longer outage would be refused forever | the envelope gains `sentAt`, set and signed afresh on every attempt; Wavely checks freshness on `sentAt` and keeps `timestamp` as the event time (W9). A 4xx other than 429 goes straight to the dead-letter table |
| R4 | A crash between writing the idempotency key and WhatsApp's answer leaves the key `pending` forever | the WhatsApp message id is generated and stored before the send; after a restart the row is marked `unknown`, and resent once under the same id only with `FASTWA_RESEND_PENDING=true`, off until spike S8 passes |
| R5 | A master key passed as an environment variable shows in `docker inspect` | *Decided:* sealed start. The worker starts locked, `cmd/channels` sends the key to `POST /api/v2/unseal`, and it lives in memory only (W10) |
| R6 | One SQLite file with a disk sync per message stalls at 300 sessions | one writer task with group commit: every 5 ms or 64 writes, whichever comes first. A delivery receipt still waits for its commit |

### Reliability

| # | Problem | Fix |
| --- | --- | --- |
| R7 | A 6-hour backup gap loses every number paired since | *Decided:* a backup right after each pairing, then hourly (W8) |
| R8 | A dead proxy could push a number onto the worker's own IP | *Decided:* the session waits offline with reason `proxy_unreachable` and never connects directly; DNS resolves through the proxy; Wavely shows the alert (W12) |
| R9 | WhatsApp can retire a client version and fail every session at once | an alert when sessions fail with a version refusal (`FastwaClientOutdated`, from `fastwa_sessions_failed{reason}`), a release path under one hour, and a canary session per environment. The client version is compiled in with the library; a retired version needs a new image, not a setting (see [Client version retired](operations.md#client-version-retired)) |
| R10 | A full disk would lose writes | at 85% the worker stops accepting sessions and media and turns `/readyz` false; at 95% it stops acknowledging inbound messages, so WhatsApp holds them |
| R11 | No alert rules were defined | alerts on: sessions not `WORKING` above 5%, oldest outbox row above 5 min, any dead letter, RSS above 80%, disk above 85%, a worker sealed above 2 min, last backup older than 2 h, clock drift above 2 s, a worker that cannot be scraped or a series gone missing, a retired client version, and sends failing above 5%; each rule names its runbook heading |
| R12 | A number could not move between FastWA workers without a new QR scan | *Decided, first release:* export from one worker, import on another, under Wavely's placement lock. The old worker deletes the keys only after the new one confirms (W11, spike S9) |
| R13 | Two workers on one host fail together | a placement rule spreads FastWA services across nodes once there is more than one |
| R14 | No upgrade procedure | snapshot first, one worker at a time at a quiet hour, forward-only migrations; rollback restores the snapshot on the previous image digest |
| R15 | One flooded number could delay every other | the webhook sender serves sessions round-robin, each behind a token bucket; sends draw from a bucket per key and session; the writer is one FIFO queue bounded by the callers that await it, so one session's inbound writes can queue ahead of another's (tracked in [open-work.md](open-work.md)) |
| R16 | Stale-webhook checks depend on clocks | NTP on every host and the drift alert in R11 |
| R17 | No runbooks | `docs/operations.md` covers five incidents: worker will not unseal, bulk logouts, outbox growing, disk full, restore from backup |

### Security and privacy

| # | Problem | Fix |
| --- | --- | --- |
| R18 | Seven days of message text would sit on the worker | *Decided:* only message ids and times are kept. The history route answers ids and times with empty bodies, and Wavely settles uncertain sends through `/api/v2/sends/{key}` |
| R19 | A removed number's keys stay in older backups | *Decided:* a removal triggers a fresh backup and deletes that worker's older ones, so the keys are gone everywhere within minutes (W8) |
| R20 | Keys could leak through a core dump or swap | core dumps off, the process not dumpable, swap off for the container, keys wiped on drop, and whatsapp-rust's `danger-skip-tls-verify` feature banned in `deny.toml` |
| R21 | Backup export hands out every key, and no key could be rotated | export needs its own scope `backup:export`, held only by `cmd/channels`, and every call is audited. API key, master key and webhook key each rotate without downtime; a master-key rotation rewraps the data key only |
| R22 | Inbound message text can try to instruct an agent using the MCP server | message text is returned marked as untrusted data; each MCP key carries a recipient allowlist and a daily send cap; the HTTP transport binds to localhost by default and checks `Origin` |
| R23 | A QR code links a number for whoever sees it | never logged or cached, served with `Cache-Control: no-store`, and expired on WhatsApp's own rotation |
| R24 | ffmpeg's source and licence were unspecified | an LGPL build, pinned by checksum in the Dockerfile |
| R25 | A bug could let one session's key or file token reach another session | `tests/security` proves a scoped key and a file token for one session are refused on every route of another |

### Long-term

| # | Problem | Fix |
| --- | --- | --- |
| R26 | whatsapp-rust is a young project | the pinned version is mirrored in the Biwara-Solution organisation, and only `fastwa-whatsapp` imports it |
| R27 | Wavely's adapter will drift from FastWA | a Wavely CI job runs its WhatsApp checks against the FastWA image, not only the stub (W13) |
| R28 | The unofficial protocol can always draw a ban | unchanged by any engine. WhatsApp's Cloud API as a second channel type is the only guarantee, and is its own project |

## Decisions needed before the plan

Each has a recommended answer; approving the design accepts the recommendations unless you change one.

| # | Question | Recommended | Alternative |
| --- | --- | --- | --- |
| D1 | Keep converting non-MP4 video in the engine? | yes, ffmpeg sandboxed in the image (+60 MB image) | refuse non-MP4 video with 422 and convert nowhere |
| D2 | Where do the Wavely changes W1 to W6 get committed? | the Wavely repository, on a branch, one commit per task | FastWA only, Wavely changes left to you |
| D3 | Who is the MCP server for? | operators and standalone FastWA now; a tenant MCP on Wavely's platform API later, as its own design | tenants reach FastWA's MCP directly, which bypasses Wavely's tenancy and ledger |
| D4 | GHCR package visibility | private to Biwara-Solution | public |
| D5 | Moving existing numbers off WAHA | new numbers go to FastWA; existing ones move only when a customer re-pairs, since sessions cannot move between engines | a planned re-pair day per customer |
| D6 | mTLS between `cmd/channels` and workers | later, when a worker runs off Wavely's hosts | now |
| D7 | Commit author | the `user.name` and `user.email` already set in your Wavely checkout | a name and email you give |

Once you approve, the next step is the implementation plan: phase 0 spikes, then one task per row of this design, each with its tests, its doc page and its commit.
