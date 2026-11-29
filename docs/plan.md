# FastWA implementation plan

This plan builds the engine described in [design.md](design.md) in 79 tasks across six phases.
Each task is one commit. A phase ends at a gate, and a failed gate stops the next phase.

Status on 30 November 2026: every task below is built and released (v1.0.0 to v1.0.2). This page is the record of how the build was ordered, not a worklist: live work is in [open-work.md](open-work.md), and decisions after the plan are in [decisions.md](decisions.md).

## How to work a task

1. Read the task and the design section it names.
2. Write the test first, in the folder the task names under `tests/`. Run it and see it fail.
3. Write the smallest code that makes it pass.
4. Run the gates:
   ```
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic
   cargo test --workspace
   cargo deny check
   ```
5. If the task adds or changes a route, update its page under `docs/api/` in the same commit.
6. Commit with the message the task gives.

## Rules that hold for every task

- **Commits.** Conventional Commits. Author `fortino22 <153838130+fortino22@users.noreply.github.com>`
  and nobody else: no co-author line, no session link, no generated-by line, in commits and in
  pull request descriptions. Fetch and rebase on the remote before the first commit of a session.
- **Tests live outside the source.** `tests/` is the workspace member `fastwa-tests`. Each feature
  folder is one integration test target (`tests/sessions/main.rs`). No `#[cfg(test)]` modules in
  the crates.
- **No comments in source.** Names carry intent. A reason that needs words goes in `docs/`. A
  deferred shortcut goes in `docs/open-work.md`.
- **Ponytail.** The smallest change that solves the task. No abstraction without a second user.
  No new crate where the standard library or a crate already in `Cargo.lock` does the job.
- **Antislop.** Every sentence in docs, errors, logs and commit messages is plain and specific.
- **SOLID by ports.** Use cases in `fastwa-core` depend on traits. Only `fastwa-whatsapp` imports
  whatsapp-rust. Only `fastwa-store` imports rusqlite. Only `fastwa-server` wires them.
- **Safety.** `#![forbid(unsafe_code)]` in every crate. No `unwrap` or `expect` outside `tests/`.
  No message text, caption, phone number, key or token in a log line or a metric label.
- **Fixtures.** No real phone number, no real key. Numbers come from `628000000000` upward.

## What needs you

These cannot be done by an agent alone. Each task that depends on one is marked **needs you**.

| Need | For |
| --- | --- |
| A machine with Rust (stable, pinned in `rust-toolchain.toml`), Docker and internet | every build and test; the planning session had neither cargo nor network |
| One spare WhatsApp number to pair, and a phone to scan its QR | phase 0, the drills, the canary |
| Two SOCKS5 or HTTP proxies | spike S5, task 1.23 |
| Push rights on `Biwara-Solution/FastWA` and permission for its Actions to write packages | task 1.25 |
| A mirror of whatsapp-rust under Biwara-Solution | task 0.12 |
| A licence choice for the repository; until then crates carry `publish = false` and no licence file | task 0.1 |
| Deploy access to the three Swarm nodes | phases 4 and 5 |

## Phase 0: skeleton and spikes

The spikes test the nine assumptions in the design's risk table. Spike code lives in `spikes/`,
outside the workspace's default members, and is never shipped. Each spike writes its result to
`docs/spikes.md`: what was run, what was seen, pass or fail.

### 0.1 Workspace skeleton
- Build: root `Cargo.toml` with members `crates/fastwa-core`, `-store`, `-whatsapp`, `-server`,
  `-mcp` and `tests`; `rust-toolchain.toml`; `rustfmt.toml`; `clippy.toml`; `deny.toml` (licences,
  advisories, and a ban on whatsapp-rust's `danger-skip-tls-verify` feature); `.gitignore`;
  `.dockerignore`; `.github/workflows/checks.yml` running the four gates.
- Test: `tests/support/main.rs` with one test that the workspace builds.
- Commit: `chore: workspace skeleton and gates`

### 0.2 Spike harness (needs you)
- Build: `spikes/harness`, a small program that pairs the test number by QR in the terminal with
  whatsapp-rust at the exact version pinned in the root manifest, and prints RSS every 10 s.
- Done when: the test number pairs and stays connected for 10 minutes.
- Commit: `chore(spikes): pairing harness`

### 0.3 to 0.11 Spikes S1 to S9 (needs you)
One task and one commit per spike, in the order of the design's table. Each follows the table's
"Spike" column and records the result.

| Task | Spike | Pass when |
| --- | --- | --- |
| 0.3 | S1 receipt after handler | a process killed inside the handler gets the same message again after restart |
| 0.4 | S2 history sync off | RSS stays under 30 MB while an account with years of chats pairs |
| 0.5 | S3 own storage backend | the library runs on a store we implement, with no SQLite file of its own |
| 0.6 | S4 streamed media | a 25 MB upload and download each add under 8 MB of RSS |
| 0.7 | S5 proxy per session | two sessions leave through two proxies and no DNS query leaves the host directly |
| 0.8 | S6 restore from snapshot | a session restored from an hour-old copy reconnects and receives new messages |
| 0.9 | S7 small buffers | 16 KB buffers are accepted and messages still flow |
| 0.10 | S8 same-id resend | a message sent twice under one id shows once on the phone |
| 0.11 | S9 session export | keys exported from one process work in another without a new QR scan |

Commit for each: `chore(spikes): S<n> <name>, <pass|fail>`

### 0.12 Gate 0 (needs you)
- Build: mirror the pinned whatsapp-rust under Biwara-Solution and point the manifest at the mirror.
  For every failed spike, change `docs/design.md` to the table's fallback and say so in `docs/spikes.md`.
- Done when: every spike has a recorded result and the design matches them.
- Commit: `docs: spike results and design amendments`

## Phase 1: engine core

Ends with an image that pairs numbers, sends text and delivers webhooks, and that passes Wavely's
own fixtures.

### 1.1 Domain types
- Build: `fastwa-core::domain`: `SessionName`, `ChatId`, `MessageId`, `SessionStatus`, `Engine`
  and the error enum, each validated at construction.
- Test: `tests/sessions/names.rs`: accepted and refused names and chat ids, including a path
  separator, a group id and an empty string.
- Commit: `feat(core): domain types`

### 1.2 Ports and fakes
- Build: traits `Protocol`, `SessionStore`, `Outbox`, `Idempotency`, `Spool`, `Converter`, `Clock`
  in `fastwa-core::port`. In `tests/support`: a fake for each, a fake clock and a webhook sink.
- Test: `tests/support/fakes.rs`: the fake `Protocol` replays a scripted event list in order.
- Commit: `feat(core): ports and test fakes`

### 1.3 Store: open, migrate, check
- Build: `fastwa-store` opens SQLite in WAL with `synchronous=FULL`, runs forward-only migrations
  from `crates/fastwa-store/migrations`, and runs `integrity_check` at start.
- Test: `tests/store/open.rs`: a fresh file migrates; a corrupted file stops with `StoreCorrupt`.
- Commit: `feat(store): sqlite open, migrations, integrity check`

### 1.4 Store: encryption at rest and the sealed state
- Build: a random data key wrapped by the master key (AES-256-GCM). Every secret column is sealed
  with the data key and the row's id as associated data. Without the master key the store is `Sealed`
  and every read of a secret fails. Master-key rotation rewraps the data key only.
- Test: `tests/store/sealed.rs`: sealed reads fail; unseal with the wrong key fails; a row moved to
  another id fails to open; rotation keeps every row readable.
- Commit: `feat(store): sealed data key and encrypted columns`

### 1.5 Store: one writer, group commit
- Build: a single writer task that commits every 5 ms or 64 writes, whichever comes first. A caller's
  future resolves only after its commit.
- Test: `tests/store/group_commit.rs`: 1,000 concurrent writes land in under 100 commits; a write is
  never reported done before it is on disk (checked by reopening after a simulated crash).
- Commit: `feat(store): group commit writer`

### 1.6 Store: sessions and API keys
- Build: session rows (name, config, status, proxy, webhook URL and HMAC key) and API keys hashed
  with Argon2id, with scopes and a session list.
- Test: `tests/store/sessions.rs`, `tests/security/keys.rs`: round trips; a key is never readable
  back; comparison is constant time (the `subtle` crate).
- Commit: `feat(store): sessions and hashed api keys`

### 1.7 Session state machine and start limiter
- Build: the six states of the design, the limiter (8 starts at once) and reconnect with full jitter
  from 2 s to 5 min. A phone logout or a ban stops reconnecting.
- Test: `tests/sessions/lifecycle.rs` with the fake clock: every transition; 50 starts never run
  more than 8 at once; backoff stays inside its bounds; a logout ends in `FAILED` with its reason.
- Commit: `feat(sessions): state machine, start limiter, jittered reconnect`

### 1.8 Protocol adapter
- Build: `fastwa-whatsapp` implements `Protocol` on whatsapp-rust with default features off,
  history sync dropped, and 16 KB buffers. It maps library events to `fastwa-core` events.
- Test: `tests/sessions/protocol_contract.rs`: the same contract test runs against the fake and,
  behind `--ignored`, against the library's mock server.
- Commit: `feat(whatsapp): protocol adapter on whatsapp-rust`

### 1.9 Library storage on our store
- Build: the library's storage trait implemented over `fastwa-store`, with one worker-wide LRU
  budget (64 MB) in front of it.
- Test: `tests/store/signal_state.rs`: state survives a restart; the cache never exceeds its budget
  under 300 simulated sessions.
- Commit: `feat(whatsapp): signal state on the encrypted store`

### 1.10 Server shell
- Build: `fastwa` binary: config from environment (WAHA's names where Wavely sets them, `FASTWA_*`
  for the rest), JSON logs with redaction, graceful shutdown inside 45 s, `GET /ping`, `/healthz`,
  `/readyz`, `GET /api/server/version` with the `features` list.
- Test: `tests/server/shell.rs`: version answers at or above `2026.6.1`; `/readyz` is 503 while
  sealed; SIGTERM flushes and exits; a log line with a phone number in it fails the redaction test.
- Docs: `docs/api/server.md`, `docs/configuration.md`
- Commit: `feat(server): config, logging, health and version`

### 1.11 Auth, limits and unseal
- Build: `X-Api-Key` middleware (`health` and `ping` excluded), body caps, JSON depth limit, one
  error-to-status map, per-key rate limit, `POST /api/v2/unseal`.
- Test: `tests/security/auth.rs`: no key, wrong key, right key; an oversized body is cut at the cap;
  every route but `/ping`, `/healthz` and unseal refuses while sealed.
- Docs: `docs/api/keys.md`, `docs/security.md`
- Commit: `feat(server): api key auth, request limits, unseal`

### 1.12 Session routes
- Build: `POST /api/sessions`, `GET /api/sessions`, `GET`/`PUT`/`DELETE /api/sessions/{name}`,
  `start`, `stop`, `restart`, `logout`, `capping`. The webhook URL must match `FASTWA_WEBHOOK_ALLOW`.
- Test: `tests/sessions/routes.rs`: each route's success and each error; a webhook URL off the
  allowlist is refused with 422; a second session with one name is 409.
- Docs: `docs/api/sessions.md`
- Commit: `feat(sessions): waha session routes`

### 1.13 Pairing routes
- Build: `GET /api/{session}/auth/qr` (PNG and raw), `POST /api/{session}/auth/request-code`.
  Responses carry `Cache-Control: no-store`; a QR value is never logged.
- Test: `tests/pairing/routes.rs`: QR before, during and after pairing; an expired QR is not served.
- Docs: `docs/api/pairing.md`
- Commit: `feat(pairing): qr and pair code routes`

### 1.14 Outbox
- Build: inbound events written to the outbox in the same commit as the Signal state they came
  with. Rows are ordered per chat. A cap of 1 GB compacts delivered rows first.
- Test: `tests/webhooks/outbox.rs`: a crash after the commit keeps the event; a crash before it
  leaves neither the event nor the new state.
- Commit: `feat(events): durable outbox`

### 1.15 Event mapping
- Build: `message`, `message.any`, `message.ack`, `message.edited`, `message.revoked`,
  `message.reaction`, `presence.update`, `session.status` in WAHA's envelope with `engine: "FASTWA"`,
  `timestamp` as the event time and `sentAt` as the attempt time. Group, channel and broadcast
  chats are dropped at the source.
- Test: `tests/webhooks/envelopes.rs`: each event equals its golden JSON; a group message produces
  no row.
- Docs: `docs/api/webhooks.md`
- Commit: `feat(events): waha event envelopes`

### 1.16 Webhook sender
- Build: HMAC-SHA512 over the body in `X-Webhook-Hmac`, with the algorithm, request id and timestamp
  headers. 32 in flight, one chat in order, sessions served round-robin with a token bucket each.
  A timeout, 5xx or 429 retries at 1 s, 5 s, 30 s, 2 min, then every 5 min for 24 hours with jitter,
  re-stamped and re-signed each time. Any other 4xx dead-letters at once.
- Test: `tests/webhooks/delivery.rs` with the sink and fake clock: order per chat; the retry
  schedule; a re-signed retry verifies; a 400 dead-letters; one flooded session does not starve another.
- Commit: `feat(webhooks): signed delivery with retries and dead letters`

### 1.17 Idempotency ledger
- Build: a key is written `pending` with a pre-generated WhatsApp message id before the send, then
  `sent` or `failed`. The same key returns the stored result. At start, a `pending` row is resent
  once under its id if spike S8 passed, otherwise marked `unknown`. Keys are swept after 7 days.
- Test: `tests/sending/idempotency.rs`: a repeated key sends once; a crash between write and answer
  ends `sent` or `unknown`, never a second message; the sweep frees old keys.
- Commit: `feat(messages): idempotent sends`

### 1.18 Text, seen and typing
- Build: `POST /api/sendText`, `/sendSeen`, `/startTyping`, `/stopTyping`, the `Idempotency-Key`
  header on sends, `GET /api/v2/sends/{key}`. WhatsApp's 463 and 475 surface as WAHA reports them.
- Test: `tests/sending/text.rs`: success, each refusal, a send to a stopped session (404), the
  status lookup in each of its three states.
- Docs: `docs/api/sending.md`
- Commit: `feat(messages): text, seen, typing and send status`

### 1.19 Edit, delete and recent ids
- Build: `PUT` and `DELETE /api/{session}/chats/{chat}/messages/{id}`;
  `GET /api/{session}/chats/{chat}/messages` answering ids and times with empty bodies, kept 7 days.
- Test: `tests/messages/change.rs`, `tests/messages/recent.rs`: no message text is found in the
  database file after a send and a receive.
- Docs: `docs/api/messages.md`
- Commit: `feat(messages): edit, delete and recent ids`

### 1.20 Contacts
- Build: `GET /api/contacts/check-exists`, `GET /api/contacts/profile-picture`,
  `GET /api/{session}/lids/{id}`.
- Test: `tests/contacts/routes.rs`
- Docs: `docs/api/contacts.md`
- Commit: `feat(contacts): number check, picture and lid lookup`

### 1.21 Presence
- Build: `POST /api/{session}/presence/{chat}/subscribe`, `GET /api/{session}/presence/{chat}`.
- Test: `tests/presence/routes.rs`
- Docs: `docs/api/presence.md`
- Commit: `feat(presence): subscribe and read`

### 1.22 Capacity
- Build: `GET /api/v2/server/load`; at 80% of the memory limit or 85% of the disk, new sessions get
  503 and `/readyz` turns false; at 95% of the disk, inbound messages are not acknowledged.
- Test: `tests/capacity/watermarks.rs` with a fake stats source.
- Commit: `feat(capacity): load report and high-water marks`

### 1.23 Proxy per session (needs you for the live check)
- Build: SOCKS5 and HTTP proxy from the session config, DNS through the proxy, and no direct
  connection ever: a dead proxy puts the session in `FAILED` with reason `proxy_unreachable`.
- Test: `tests/sessions/proxy.rs`: a refused proxy never produces a direct dial (the fake dialer
  records every address).
- Commit: `feat(sessions): per-session proxy, fail closed`

### 1.24 Compatibility suite
- Build: the request and response bodies from Wavely's `wavely-be/internal/adapter/waha/*_test.go`
  copied to `tests/compat/fixtures`, and a runner that replays each against the v1 routes.
- Test: `tests/compat/main.rs`: every fixture matches byte for byte after JSON normalisation.
- Commit: `test(compat): replay wavely's waha fixtures`

### 1.25 Image and release (needs you)
- Build: `Dockerfile` (cargo-chef, release with LTO, `debian:bookworm-slim` by digest, user 10001,
  tini). `.github/workflows/release.yml`: on a `v*` tag, build amd64 and arm64, push to
  `ghcr.io/biwara-solution/fastwa`, attach SBOM and provenance, sign with cosign keyless, fail on a
  HIGH or CRITICAL Trivy finding.
- Done when: `docker pull ghcr.io/biwara-solution/fastwa:0.1.0` works on a host that pulls Wavely's
  images, and `cosign verify` passes.
- Commit: `ci: docker image and signed release to ghcr`

### 1.26 Crash and restart drills (needs you)
- Build: `tests/drills/crash.rs` and `restart.rs`, ignored by default, run against the image with
  the test number: `kill -9` during inbound traffic, and a restart with every session connected.
- Done when: no inbound message is lost across ten kills; restart RSS stays under the limit.
- Commit: `test(drills): crash and restart`

**Gate 1:** `tests/compat` is green, the crash drill loses nothing, and version 0.1.0 is pullable.

## Phase 2: media, security, operations, MCP

### 2.1 Encrypted spool
- Build: spool files written in 64 KB AES-256-GCM chunks (STREAM) under a per-job key held in
  memory; a 2 GB quota; a sweep at start that deletes every leftover file.
- Test: `tests/media/spool.rs`: no plaintext marker appears in the file; a flipped byte fails to
  read; a full quota refuses; leftovers are gone after start.
- Commit: `feat(media): encrypted spool with quota`

### 2.2 Type and size checks
- Build: type sniffed from the first bytes, an allowlist per kind, size limits from config.
- Test: `tests/media/sniff.rs`: an executable named `.jpg` is refused; each allowed type passes.
- Commit: `feat(media): sniffed types and size limits`

### 2.3 Streamed media upload route
- Build: `POST /api/v2/send/media`: one JSON part, one file part, one digest part; declared size
  checked before the file is read; a minimum rate of 64 KB/s after 10 s; a 5 minute deadline;
  4 jobs at once, 64 queued, 429 past that.
- Test: `tests/media/upload.rs`: a hash mismatch is 422; one byte over the declared size is 413; a
  slow body is cut; a nested multipart is 400; the 69th concurrent job is 429.
- Docs: `docs/api/media.md`
- Commit: `feat(media): streamed multipart send`

### 2.4 Media messages
- Build: streamed WhatsApp media encryption and chunked upload with resume, then image, video,
  voice and file messages. The v1 base64 routes decode into the same spool path.
- Test: `tests/sending/media.rs`: each kind; a dropped chunk resumes; RSS grows under 8 MB for a
  25 MB file (measured in the drill).
- Commit: `feat(messages): image, video, voice and file sends`

### 2.5 Sandboxed video conversion
- Build: ffmpeg as a child process on a 128 MB tmpfs, one at a time, with seccomp, no network,
  `-protocol_whitelist file`, an input format allowlist, 512 MB and 120 s limits. The Dockerfile
  adds an LGPL ffmpeg pinned by checksum.
- Test: `tests/media/convert.rs`: a WebM becomes playable MP4; a timeout kills the child; nothing
  is left on the tmpfs; the spool directory never holds plaintext.
- Commit: `feat(media): sandboxed video conversion`

### 2.6 Thumbnails
- Build: image thumbnails with the `image` crate, refused above 40 megapixels from the header.
- Test: `tests/media/thumbnail.rs`: a 60,000 by 60,000 header is refused before decoding.
- Commit: `feat(media): bounded thumbnails`

### 2.7 Inbound media
- Build: download from WhatsApp verified (HMAC, SHA-256) and decrypted as it streams into the spool;
  `GET /api/files/{token}` with a 128-bit token bound to its session; deletion after
  `WHATSAPP_FILES_LIFETIME`.
- Test: `tests/media/inbound.rs`: a tampered file never produces `media.url`; a token for one
  session is 404 for another; the file is gone after its TTL.
- Commit: `feat(media): verified inbound files with ttl`

### 2.8 Backup and restore
- Build: `GET /api/v2/backup` streams a snapshot made with SQLite's online backup, under the scope
  `backup:export`, with an audit row per call. `fastwa restore <file>` loads one before start.
- Test: `tests/backup/roundtrip.rs`: a restored store opens with the same master key and fails
  with another; a key without the scope gets 403.
- Docs: `docs/api/keys.md`, `docs/operations.md`
- Commit: `feat(store): encrypted backup and restore`

### 2.9 Session export and import
- Build: `POST /api/v2/sessions/{name}/export` stops the session and returns its sealed keys;
  `POST /api/v2/sessions/import` loads them; the source deletes only on a confirm call.
- Test: `tests/sessions/move.rs`: a moved session starts on the target; an unconfirmed export can
  be rolled back on the source.
- Docs: `docs/api/sessions.md`
- Commit: `feat(sessions): export and import between workers`

### 2.10 Scoped keys and rotation
- Build: `/api/v2/keys` create, rotate, revoke, with scopes, a session list, a recipient allowlist
  and a daily send cap. Worker key and webhook key rotate with an overlap window.
- Test: `tests/security/scopes.rs`: every route against every scope; the send cap; both keys work
  during an overlap and the old one stops after it.
- Commit: `feat(keys): scoped keys, caps and rotation`

### 2.11 Cross-session isolation
- Build: nothing new; this task is the proof.
- Test: `tests/security/isolation.rs`: a key scoped to session A is refused on every route of
  session B, generated from the router so a new route is covered without editing the test.
- Commit: `test(security): cross-session isolation`

### 2.12 Process hardening
- Build: core dumps off and the process not dumpable at start; keys in `zeroize` wrappers.
- Test: `tests/security/process.rs`: `RLIMIT_CORE` is 0 inside the image.
- Docs: `docs/security.md` lists the container flags the stack file must set.
- Commit: `feat(server): process hardening`

### 2.13 Metrics and alerts
- Build: `/metrics` on port 9090; `deploy/alerts.yml` with the eight alerts of R11.
- Test: `tests/server/metrics.rs`: no label carries a chat id, number or session secret.
- Docs: `docs/operations.md`
- Commit: `feat(server): metrics and alert rules`

### 2.14 Dead letters
- Build: `GET /api/v2/webhooks/dead`, `POST /api/v2/webhooks/dead/replay`.
- Test: `tests/webhooks/dead.rs`
- Docs: `docs/api/webhooks.md`
- Commit: `feat(webhooks): dead letter list and replay`

### 2.15 Fuzz targets
- Build: `fuzz/` with a target per request decoder and one for the multipart parser; a nightly
  workflow runs each for 10 minutes.
- Commit: `test(fuzz): request decoders`

### 2.16 MCP server
- Build: `fastwa-mcp` with stdio and Streamable HTTP (localhost by default, `Origin` checked), the
  tools of the design, `confirm: true` on destructive ones, tools filtered by the key's scopes,
  inbound text returned in a field marked untrusted.
- Test: `tests/mcp/tools.rs`: a `messages:send` key lists no destructive tool; a delete without
  `confirm` is refused; a recipient off the allowlist is refused.
- Docs: `docs/mcp.md`
- Commit: `feat(mcp): scoped mcp server`

### 2.17 Docs parity and runbooks
- Build: a page per API group with request, response and every error for each route; five runbooks
  in `docs/operations.md`. A test walks the router and fails for a route with no doc entry.
- Test: `tests/server/docs_parity.rs`
- Commit: `docs: api reference and runbooks`

### 2.18 README
- Build: what FastWA is, a 60-second start with `docker run`, the configuration table, links to the
  API pages, how it differs from WAHA, credits to whatsapp-rust and WAHA. No badge wall, no
  feature adjectives.
- Commit: `docs: readme`

### 2.19 Soak (needs you)
- Build: `tests/drills/soak.rs`: 300 sessions against whatsapp-rust's mock server for 6 hours with
  a heap profile, plus the test number for real traffic.
- Done when: RSS is flat after hour one and the profile names the owner of each session's bytes.
  If the library's per-client caches lead, open the shared-cache patch as its own plan.
- Note: 300 real numbers are not available, so real per-session memory is confirmed in the canary.
- Commit: `test(drills): 300-session soak`

**Gate 2:** a 25 MB send adds under 64 MB of RSS, the image is signed and Trivy-clean, and
version 1.0.0-rc.1 is pullable.

## Phase 3: Wavely changes

In the Wavely repository, on a branch `feat/fastwa-engine` cut from `development`, one commit per
row, following Wavely's own `CLAUDE.md` (sqlc, down migrations, wiki pages, architecture tests).
Every change falls back to today's behaviour for a WAHA worker.

| Task | Change (design table) | Commit |
| --- | --- | --- |
| 3.1 | W1 engine value, version floor and defaults per engine | `feat(whatsapp): fastwa engine and per-engine defaults` |
| 3.2 | W6 intake accepts the FastWA engine | `feat(whatsapp): accept fastwa webhook envelopes` |
| 3.3 | W9 freshness on `sentAt` | `feat(whatsapp): webhook freshness reads sentAt` |
| 3.4 | W4 idempotency key and send-status lookup | `feat(whatsapp): idempotent sends and status lookup` |
| 3.5 | W3 streamed media send and attachment hashes | `feat(whatsapp): streamed media to fastwa workers` |
| 3.6 | W5 load-aware placement | `feat(whatsapp): placement honours worker load` |
| 3.7 | W7 proxy per number | `feat(whatsapp): proxy per number` |
| 3.8 | W10 master key and unseal in the probe loop | `feat(whatsapp): unseal fastwa workers` |
| 3.9 | W2 hardened services in the stack and the provisioner | `feat(deploy): hardened fastwa workers` |
| 3.10 | W8 backup loop, erasure on removal, restore command | `feat(whatsapp): worker backups` |
| 3.11 | W11 move a number between workers | `feat(whatsapp): move a number between fastwa workers` |
| 3.12 | W12 `proxy_unreachable` on the number | `feat(whatsapp): proxy failure shown on the number` |
| 3.13 | W13 checks run against the FastWA image | `ci: whatsapp checks against fastwa` |

**Gate 3:** Wavely's tests and checks are green with WAHA still the default engine.

## Phase 4: canary (needs you)

| Task | What |
| --- | --- |
| 4.1 | Deploy `fastwa1` from the stack file on one node, sealed, pinned by digest |
| 4.2 | Pair test numbers only; run real conversations, media of every kind, a 25 MB video |
| 4.3 | Run the restore drill and one session move |
| 4.4 | Watch for two weeks: RSS per session, lost messages (must be 0), duplicate sends (must be 0), bans (must be 0), dead letters |
| 4.5 | Record the measured memory per session in `docs/operations.md` and set the capacity default from it |

**Gate 4:** two clean weeks. A ban, a lost message or a duplicate send restarts the two weeks
after its cause is fixed.

## Phase 5: rollout (needs you)

| Task | What |
| --- | --- |
| 5.1 | Deploy `fastwa2` on a second node; tag 1.0.0 |
| 5.2 | Make FastWA the placement default for new numbers |
| 5.3 | Offer each existing customer a re-pair; a number moves only when its owner scans again |
| 5.4 | Remove a WAHA worker once it holds no number; remove the WAHA service when the last is empty |

## Order and size

Phases 1 and 2 are the bulk: 45 tasks. Phase 3 can start once task 1.24 is green, in parallel with
phase 2. Nothing in phases 4 or 5 starts before gates 2 and 3 both pass.
