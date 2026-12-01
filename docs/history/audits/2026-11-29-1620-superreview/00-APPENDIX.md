# Appendix — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Known and deliberate — not findings

Candidates a domain raised and the repository's own records chose. Each domain's *Excluded* list is merged here; a candidate named twice appears once.

| Domain | Candidate | Recorded in | Why it stays |
|---|---|---|---|
| performance | Group commit's 5 ms window as the floor of every write | docs/design.md | chosen in `docs/design.md` R6 (line 399) |
| performance | ffmpeg conversion on the send request, one at a time | docs/design.md:197 | `docs/design.md:197` and R2 (line 395). |
| structure | `spikes/src/transport.rs` against `crates/fastwa-whatsapp/src/transport.rs` (A16 copy) | docs/spikes.md:1-8 | `docs/spikes.md:1-8` ("never shipped", own workspace). |
| structure | Spike results pending, `spikes/Cargo.lock` | docs/spikes.md | `docs/spikes.md` summary table. |
| structure | Test-only `pub` seams (noted in `03-structure.md`) | CLAUDE.md | follow from CLAUDE.md "Tests live in `tests/`, never inside a crate"; one line, not filed. |
| structure | The MCP crate's own `hex`, `ALL_RECIPIENTS` and tool vocabulary | CLAUDE.md | CLAUDE.md Layout ("an HTTP client only"). |
| database | Destructive migrations 0007, 0010, 0011, 0014 and 0015 (drop or empty tables) | docs/operations.md:131-136 | all added before v0.1.0 docs/operations.md:131-136 records the two that matter on upgrade. |
| database | No down migrations | docs/design.md:412 | forward-only by decision, docs/design.md:412 (R14). |
| database | The stored Argon2 admin hash is never read for verification | docs/security.md:8-10 | chosen or recorded as by design in the record named |
| infrastructure | `/metrics` port without a key | docs/security.md:31-33 | chosen or recorded as by design in the record named |
| infrastructure | Rollback by snapshot restore, forward-only migrations | docs/design.md:412 | docs/design.md:412 (the runbook gap is filed as K-04: no procedure exists outside the table row). |
| events | Any other 4xx dead-letters at once | docs/design.md:150 | chosen or recorded as by design in the record named |
| access | The data key never rotates, only the master key rewraps it | docs/design.md:424 | docs/design.md:424 (R21 chose "rewraps the data key only"). |
| access | `/metrics` is open on its own port | docs/security.md:33 | chosen or recorded as by design in the record named |
| access | The peer limit reads the TCP peer only | docs/security.md:11 | chosen or recorded as by design in the record named |
| access | The `key_mac_secret` sits in `meta` in clear, so keys verify while sealed | docs/security.md:9 | chosen or recorded as by design in the record named |
| access | Session names, webhook URLs and config are unsealed in the store and backups | docs/operations.md:19 | chosen or recorded as by design in the record named |
| tests | Drills, soak and load runs outside the gate | docs/drills.md | `docs/drills.md` by design. |
| system design | `deny_unknown_fields` on v2 bodies forces Wavely to wait for a worker upgrade before it sends a new field | docs/design.md:223 | chosen as "strict schemas" (docs/design.md:223). |
| system design | One SQLite file per worker, where a corrupt file stops all sessions | docs/design.md:159, docs/operations.md:23-36 | chosen (docs/design.md:159), with the restore runbook (docs/operations.md:23-36). |
| system design | mTLS between Wavely and the workers | docs/design.md:449 | chosen or recorded as by design in the record named |
| cost | Media routed through the session proxy is a deliberate choice | docs/design.md:406 | a session never connects directly (`docs/design.md:406`, R8). |
| cost | Hourly backups kept 7 days were chosen in `docs/design.md:160` and `docs/design.md:405` (R7). M-01 is about what each copy carries, not about the cadence. | docs/design.md:160, docs/design.md:405 | chosen or recorded as by design in the record named |

## Already tracked

Gaps `docs/open-work.md` already lists as owed work, one line each. The last column carries what this sweep adds where a domain found the cost worse than recorded.

| Domain | Gap | Tracked in | What this sweep adds |
|---|---|---|---|
| performance | `SignalState::list` decrypting every row of a kind on prekey upload and maintenance timers | docs/open-work.md:80 | — |
| performance | Sent-message cap re-reading all rows after a start or a sweep | docs/open-work.md | — |
| performance | One blocking thread per webhook POST in flight, 32 at most | docs/open-work.md | — |
| performance | Synchronous store reads (`session_network`, `schema_version`, `live_inbound_file_ids`, `inbound_file_count`) on async threads | docs/open-work.md | — |
| performance | Idle polling every 200 ms, and a large `due` list holding a reader | docs/open-work.md:128, docs/open-work.md:133 | The scan and decrypt cost filed as P-03 is worse than recorded: open-work names the reader hold, not the O(n) scan or the per-wake decrypt of up to 9,600 rows. |
| performance | Resume starting all sessions at once | docs/open-work.md:117 | The serial `turns` lock filed as R-07 is what makes that start slow, and open-work does not record it. |
| performance | v1 base64 media bodies held whole in memory | docs/open-work.md | — |
| performance | Session bundle built whole in memory for moves | docs/open-work.md | — |
| performance | Small dead-letter and last-backup queries on each `/metrics` scrape | docs/open-work.md | — |
| scalability | Outbox fills the disk during a Wavely outage longer than the cap | docs/open-work.md | — |
| scalability | `due` holds a reader, capped at 32 rows per session | docs/open-work.md | P-03 covers the decrypt-and-requery cost, which is worse than recorded. |
| scalability | Webhook sender polls every 200 ms when idle, and dead-letter list takes only `limit` and `session` | docs/open-work.md | — |
| scalability | Resume starts every session at once behind the start limiter | docs/open-work.md | — |
| scalability | `SignalState::list` decrypts every row of a kind | docs/open-work.md | — |
| scalability | `PresenceBook` 1,000-chat cap | docs/open-work.md | — |
| scalability | Synchronous reads `session_network`, `schema_version`, `live_inbound_file_ids`, `inbound_file_count`, and the 4-reader pool | docs/open-work.md | — |
| scalability | `clear` of a large session holds its statement journal in memory | docs/open-work.md | — |
| scalability | 384M worker limit against the design's 2 GiB for 300 sessions | docs/open-work.md | — |
| scalability | Webhook delivery holds one blocking thread per request, 32 at most | docs/open-work.md | — |
| structure | Worker-key rotation lasting only until restart | docs/open-work.md:17 | — |
| database | Argon2 parameters not stored per key; `SignalState::list` decrypts every row; `temp_store = MEMORY` and `cache_size`; the dead-letter list takes only `limit` and `session`; recent ids and timestamps in the clear; a deleted session's pending events dropped as delivered; the export hold as a `meta` row; the four synchronous reads | docs/open-work.md. | — |
| caching | whatsapp-rust per-client caches (signal write-behind, device lists, group metadata) outside the 64 MB budget, duplicating bytes the LRU also holds | docs/open-work.md:96-98 | — |
| caching | Key changed by editing the store directly stays valid for up to 30 s | docs/open-work.md:5-6 | — |
| caching | First `store_sent_message` after a start reads every sent-message row; group metadata not persisted | docs/open-work.md | — |
| caching | SQLite page cache growth without `cache_size` | docs/open-work.md:280-285 | — |
| infrastructure | Swarm cannot set `pids_limit`, `memswap_limit`, `mem_swappiness` | docs/security.md:77, open-work.md:290-296 | — |
| infrastructure | Action references by version tag, no Dependabot/Renovate for base digests | open-work.md:167-168 | — |
| infrastructure | Trivy `--ignore-unfixed` | open-work.md:162-164 | — |
| infrastructure | arm64 built under QEMU | open-work.md:165-166 | — |
| infrastructure | ffmpeg build size and licence offer | open-work.md:209-215 | — |
| infrastructure | `/scratch` tmpfs must be supplied by the stack | open-work.md:216-218 | — |
| reliability | A crash between a status, ack or presence event and its commit loses it | docs/open-work.md | — |
| reliability | Library mailbox of 256 drops events | docs/open-work.md | — |
| reliability | An event held for a download at shutdown is released without media, and the download is not re-run | docs/open-work.md | — |
| reliability | Webhook delivery blocks one thread per request (cap 32), and `retries` config is ignored | docs/open-work.md | — |
| reliability | Resume starts every session at once | docs/open-work.md | — |
| reliability | Daily send cap counted per UTC day | docs/open-work.md | — |
| reliability | A Wavely outage longer than the outbox cap fills the disk | docs/open-work.md | — |
| reliability | `terminate_signal` and the drain wiring in `main` are untested | docs/open-work.md | — |
| reliability | Synchronous store reads on async paths (`session_network` in the webhook sender) | docs/open-work.md | — |

| Domain | Gap | Tracked in | What this sweep adds |
|---|---|---|---|
| events | Ack/presence/status lost on a crash before commit | docs/open-work.md:25-29 | — |
| events | Library mailbox of 256 drops events when full | docs/open-work.md:58-60 | — |
| events | Held media rows block a chat until restart; released with `media` null | docs/open-work.md:222-226 | — |
| events | Events of a deleted or moved session dropped as delivered | docs/open-work.md:128-131 | — |
| events | Undelivered rows never compacted; disk marks are the limit | docs/open-work.md:92-95 | — |
| events | One blocked thread per in-flight delivery; `retries` setting ignored | docs/open-work.md:124-127 | — |
| events | `fastwa_webhook_dead_total` resets at restart | docs/open-work.md:246-247 | — |
| access | A 30-second cache keeps a key changed by a direct store edit | docs/open-work.md:100-101 | — |
| access | `FASTWA_MASTER_KEY` is not cleared from the environment, and hyper's buffers are not wiped | docs/open-work.md:102-105, docs/security.md:57-59 | — |
| access | Argon2 parameters are crate defaults | docs/open-work.md:98-99 | Already tracked; T-5 is about exposure through backups, not the parameters. |
| access | The file token is not bound to a session unless `session` is passed | docs/open-work.md:322-324 | — |
| access | The daily cap counts a refused send, and the route table is hand-written | docs/open-work.md:106-111 | — |
| operability | The request id is missing from lines written by spawned tasks, and `/metrics` sets no id | docs/open-work.md | — |
| operability | `/metrics` has no key, `fastwa_webhook_dead_total` resets, and the clock-drift alert depends on Prometheus | docs/open-work.md | — |
| operability | The scratch tmpfs and ffmpeg are checked at the first conversion, not at boot | docs/open-work.md | — |
| operability | An inbound refusal on a nearly full disk leaves no log line | docs/open-work.md | — |
| operability | A held media event cannot be downloaded again after a restart | docs/open-work.md | — |
| operability | A Wavely outage longer than the 1 GB outbox cap fills the disk | docs/open-work.md | — |
| operability | `/readyz` drain wiring and `SIGTERM` are untested | docs/open-work.md | — |
| operability | The soak's RSS rule and the unmeasured library caches | docs/open-work.md | — |
| tests | Real-adapter contract run `#[ignore]` and never run | docs/open-work.md:48 | — |
| tests | `main` wiring (`Capacity`, draining flag) untested | docs/open-work.md:106 | — |
| tests | ffmpeg sandbox tests `#[ignore]`, not in CI | docs/open-work.md:190-205 | Nothing in `.github/workflows` runs them; the entry says CI is added later. |
| tests | Landlock test passes with an `eprintln` where the kernel has none | docs/open-work.md:271 | — |
| tests | `docs/api` parity cannot check the error list is complete | docs/api, docs/open-work.md | — |
| tests | `location` and WAHA-only answers not replayed in compat, media fixtures from WAHA shapes | docs/open-work.md | — |
| tests | Soak RSS rule failing, per-session library caches unmeasured | docs/open-work.md | — |
| records | design.md:239 / security.md:73 PID limit 256 not set on Swarm | design.md:239, security.md:73, docs/open-work.md:295-296, security.md:77 | — |
| records | design.md:86 rustls/WebSocket buffers "capped to match" | design.md:86, open-work.md:38-42 | — |
| records | design.md:91 heap profile per session and 300-session real soak | design.md:91, open-work.md:281-290 | — |
| records | design.md:335 image ~90 MB vs 140 MB ffmpeg | design.md:335, open-work.md:210-215 | — |
| records | Request id not on every log line (design.md:243) | design.md:243, open-work.md:99-101 | — |
| records | Capping always NONE | open-work.md:123 | — |
| dependencies | RUSTSEC-2026-0543 ignore in deny.toml:7 | deny.toml:7, docs/open-work.md:76-78 | — |
| dependencies | Action references by version tag, not SHA, and no Dependabot/Renovate to bump the digests (covers `cargo-deny-action@v2`, `cosign-installer@v3` and the rest) | docs/open-work.md:167-168 | — |
| dependencies | arm64 built under QEMU, which makes cold releases slow | docs/open-work.md:165-166 | — |
| dependencies | Release workflow never run on GitHub | docs/open-work.md:169-171 | K-08 is the PR-side gap, not that. |
| system design | A restart leaves the worker sealed until Wavely unseals it, so every restart takes all its sessions offline for that window | docs/design.md:398, docs/open-work.md:274-275 | Canary noted in docs/open-work.md:274-275. |
| system design | Acks, presence and status changes are lost on a crash between the event and its commit | docs/open-work.md:25-29 | — |
| system design | Webhook delivery on one blocking thread per request, polled every 200 ms | docs/open-work.md:124-133 | — |

| Domain | Gap | Tracked in | What this sweep adds |
|---|---|---|---|
| system design | Per-session memory unmeasured, gate 4 skipped | docs/open-work.md:281-300 | — |
| system design | File token bound to a session only by an optional query parameter | docs/open-work.md:227-229 | — |
| cost | Production's 384M limit against the advertised 300 sessions in 2 GiB, and the unmeasured per-session memory of the library | docs/open-work.md:296-300, docs/open-work.md:285-290 | — |
| cost | Image size: the ffmpeg build is about 140 MB against the design's 60 MB, and a custom build would be about a tenth of that | docs/open-work.md:210-214 | — |
| cost | The snapshot staged on disk needs free space equal to the database | docs/open-work.md:233-234 | — |
| cost | Pending outbox rows are never compacted, so a long outage fills the disk | docs/open-work.md:92-95 | — |

## Disproved

| Candidate | Why it is false | Lines that show it |
|---|---|---|
| The `due` poll scans the table in rowid order and reads the up to 4.2M delivered rows kept for 7 days. | EXPLAIN QUERY PLAN of the statement over the migrated schema (SQLite 3.42.0, scratch database) gives `SCAN o USING INDEX outbox_pending_by_chat`, a partial index over pending rows only, with a correlated `SEARCH` on the same index per row. Delivered rows are never read by the poll. The surviving cost, per-poll work proportional to pending rows plus up to 32 decrypts per session, is filed as P-03. | crates/fastwa-store/src/outbox.rs:279-295, crates/fastwa-store/migrations/0011_chat_hash.sql:18 |

## Verification

Every `high` and the ten that lead the ranking were re-opened against the cited lines in the repository after the dedupe, with a plan check where a query was the claim. Severity was set at reconcile, so it can differ from the domain return.

| Finding | Outcome | What was read or run |
|---|---|---|
| P-01 | confirmed | Read `outbox.rs:383-412` and `webhooks.rs:186-192`: compaction runs inline in the sender loop as one writer job. `EXPLAIN QUERY PLAN` over the 15 migrations gives `SCAN outbox` for the delete and for the `SUM`. |
| D-01 | confirmed | Read `sessions.rs:349-358` (the delete touches `recent_messages` and `sessions` only), `protocol.rs:276-287` (`unlinked?` returns before `state.clear`), `sessions.rs:406-422` (a failed logout is a warning, then delete and 200) and `moves.rs:181` (import inserts `signal_state` without `ON CONFLICT`). |
| K-01 | confirmed | Read `operations.md:23-36` (sessions resume, retry receipts recover), `spikes.md:24` (S6 open) and `spikes.md:364-370` (an hour-old restore can reuse message keys). `open-work.md` has no S6 entry, so nothing records the contradiction. |
| R-01 | confirmed, severity high to medium | Read `outbox.rs:193-197,286-319` and `webhooks.rs:193-196`: one failing `entry_from` fails the whole `due` and the sender polls again. The trigger (a row that fails to open) is rare, so the blast radius, not the likelihood, carries the finding. |
| R-02 | confirmed | Read `messages.rs:178-187`: `ledger.finish(...).await?` precedes `outcome?`, and `sends.rs:108-121` is a plain `UPDATE`. |
| E-01 | confirmed | Read `sessions.rs:363-370`: `let _ = outbox.commit(...)`, reached from every ack, presence and status event. |
| R-03 | confirmed | Read `inbound.rs:162-178`: one `tokio::spawn` per fresh media message, no semaphore. |
| T-01 | confirmed | Read `scopes.rs:136-139,255-290` (the checked chats come from `chat`, `chatId`, `phone`, `contactId` only) and `contacts.rs:73-88` (no recipient check on `{id}`). |
| O-01 | confirmed, severity high to medium | Grep of `.audit(` shows calls only in backup, moves and dead-letter replay. `docs/api/audit.md:3` is ambiguous about key minting and no record chooses to leave it out. |
| D-03 | confirmed | `EXPLAIN QUERY PLAN` gives `SCAN recent_messages USING COVERING INDEX recent_messages_by_time`, a whole-index scan; `recent_messages_by_age` turns it into a `SEARCH`. |
| P-03 | confirmed, severity high to medium | `EXPLAIN QUERY PLAN` refuted the delivered-rows part (see Disproved). A drain still completes (up to 32 launched per poll against 20 events a second), so the cost is CPU, not an outage. |
| K-02, K-03, O-04, O-05, Y-02 | severity high to medium | Reconcile: K-02 and K-03 cost a dead end or wasted time, not an incident; O-04 and O-05 are missing series with Wavely holding its own send outcomes; Y-02 is plausible and the unmeasured per-session figure is already tracked. |

17 findings stay `plausible` with a `Settle` line, none of them in the top ten: S-03, C-01, I-04, R-04, R-05, R-06, E-03, T-04, O-03, M-01, M-02, C-04, G-07, Y-02, A-07, B-06, M-03.

## Gates

| Gate | Result | Decisive line, or why it did not run |
|---|---|---|
| `cargo fmt --all --check` | pass | exit 0 |
| `cargo clippy` | not run | cannot compile on this Windows host: `landlock` 0.4.8 `libc::prctl` and `PR_GET_NO_NEW_PRIVS` not found; `landlock` and `seccompiler` are Linux-only (G-03) |
| `cargo test` | not run | same two crates fail to compile (`could not compile landlock`, `could not compile seccompiler`) |
| `cargo deny` | not run | it fetches the advisory database, which a read-only sweep does not do |
| Plan checks | run | `EXPLAIN QUERY PLAN` through Python's `sqlite3` 3.42.0 over a scratch database built from `crates/fastwa-store/migrations/*.sql`; nothing in the repository was touched |

## Domains not run

| Domain | Reason |
|---|---|
| 07 Frontend | no client: the repository has "No dashboard, no frontend" (`CLAUDE.md:3-4`) |
| 15 Client delivery | no browser client and no client built from a web bundle |
| 17 AI integration | no model call and no vector index; `fastwa-mcp` is an MCP server for other agents, not a model caller |
