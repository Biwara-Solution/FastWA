# Scalability — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed per-worker state, unbounded inputs, shared budgets and start-up and shutdown work at 300 sessions. Workers share nothing, so scaling out by worker is sound. The debt is inside one worker: shared budgets one session can exhaust (the key bucket, the media queue), an unbounded dead-letter replay, and a full integrity check before the listener binds.

## Findings

### S-01 — Dead-letter replay runs every held row through one writer job, with a linear `contains` per row

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `S3:crates/fastwa-store/src/dead.rs:Store::replay_dead_letters`
- **Evidence:** crates/fastwa-store/src/dead.rs:76-104, crates/fastwa-server/src/dead_letters.rs:24-29, crates/fastwa-server/src/dead_letters.rs:72-87, crates/fastwa-core/src/webhooks.rs:17
- **Cost:** the replay reads every dead-letter `seq` with no limit. For each one it runs `ids.contains` over a `Vec` of any length, which only the 1 MB body cap bounds (about 100k ids). It then runs two statements per row, all inside one `write` closure. That closure is one savepoint on the only writer thread, so every inbound ack, send record and session update waits behind it. A Wavely outage longer than `RETRY_WINDOW` (24 h) moves the whole backlog to `dead_letters`, about 1.7M rows at soak load. The documented recovery is "replay them" (`docs/operations.md`, dead-letter runbook), and a replay without `session` takes them all in one job. The list route caps `limit` at 1000; replay has no cap.
- **Complexity:** O(h · i) comparisons + O(h) statements in one writer job, h = dead letters (unbounded), i = `ids` length (≤ ~100k by body cap) → O(b log h) per job with `WHERE seq IN (…)` over a `HashSet`, b = chunk size, in chunks of b ≤ 1000
- **Fix:** cap `ids` at 1000 (the list's `MAX_LIMIT`) and refuse more with `400`. Replay in chunks of up to 1000 rows per `write` call. Use one `INSERT … SELECT … WHERE seq IN (…)` and one `DELETE … WHERE seq IN (…)` per chunk.
- **Guard:** a test in `tests/webhooks/dead.rs` that sends 1001 ids and expects `400`, and one that replays 5,000 rows and asserts more than one writer commit.

### S-02 — The media job queue is one pool of 68 for every session

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `S9:crates/fastwa-server/src/media.rs:MediaJobs`
- **Evidence:** crates/fastwa-server/src/media.rs:30-31, crates/fastwa-server/src/media.rs:53-93
- **Cost:** `admit` allows 4 running and 64 queued media sends across the whole worker and answers `429` with a 5-second retry past that. One number sending an image or video campaign fills all 68 places. Every other session's media sends are then refused until the campaign drains. Each job can include a 120 s ffmpeg conversion (`convert.rs:20`), so a video campaign holds the queue for minutes.
- **Fix:** count admitted jobs per session as well, for example at most 8 in the system per session, and refuse a session over its share before it takes a global place.
- **Guard:** a test in `tests/media/` that fills one session's share and asserts another session is still admitted.

### S-03 — Opening the store runs `PRAGMA integrity_check` over the whole database on every start

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `S10:crates/fastwa-store/src/db.rs:open`
- **Evidence:** crates/fastwa-store/src/db.rs:41-55, crates/fastwa-server/src/main.rs:136-151, docs/design.md:19, docs/operations.md:169
- **Cost:** `integrity_check` reads every page and checks every index before the API or metrics listener binds. The database grew 70.9 MB in the soak's first hour. With 7-day retention of recent ids and send keys, plus a 1 GB outbox, a full worker's file reaches a few GB. At that size the check takes minutes on the shared node disk. During that time `/healthz` does not answer. That eats the 10-minute target for a full restart (`docs/design.md:19`) before the first session starts.
- **Complexity:** O(n) pages read at every start, n = database pages (grows with retention and with sessions) → O(1) with `PRAGMA quick_check(1)` or the check moved to `fastwa restore` and to a background task after start
- **Fix:** run the full `integrity_check` only on `restore` (where `docs/operations.md:32` already requires it) and in a background task after the listener is up. At open, rely on `quick_check` or on SQLite's own corruption errors, which `classify` already maps.
- **Guard:** a drill row in `docs/drills.md` timing start on a database the size of 7 days of soak load.
- **Settle:** time `fastwa` start against a multi-GB soak copy.

### S-04 — One rate-limit bucket per API key covers all 300 sessions, and the design's per-session send pacing does not exist

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `S9:crates/fastwa-server/src/auth.rs:AuthState::take_token`
- **Evidence:** crates/fastwa-server/src/auth.rs:136-150, crates/fastwa-server/src/auth.rs:197-200, crates/fastwa-server/src/config.rs:31-32, docs/design.md:225, docs/configuration.md:25-26
- **Cost:** every authenticated request takes a token from the bucket of its key: 100 per second, burst 200. Wavely calls all 300 sessions with one worker key (`WAHA_API_KEY_FILE` in Wavely's `deploy/wavely-stack.yml`). So one company's broadcast, or a polling loop against one number, spends the shared budget. Every other company's sends, `sendSeen`, QR polls and session reads then get `429`. `docs/design.md:225` promises "per-session send pacing as a backstop to Wavely's dispatcher". Nothing in `crates/` implements it: a search for pacing finds only the webhook sender's bucket. One tenant's burst sets the latency of every tenant on the worker. The design line that promises the pacing is filed as drift under K-07.
- **Fix:** add a per-`(key, session)` bucket on the send routes (`sendText`, media sends, `sendSeen`), sized for one number's safe rate. Keep the key bucket as the abuse ceiling.
- **Guard:** a test in `tests/security/` that drains session A's send budget and asserts session B's `sendText` still answers `201`.
- **Also seen by:** system design.

### S-05 — `sendSeen` accepts any number of message ids

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `S3:crates/fastwa-server/src/sending.rs:SeenIn::message_ids`
- **Evidence:** crates/fastwa-server/src/sending.rs:34-41, crates/fastwa-core/src/messages.rs:213-232, crates/fastwa-whatsapp/src/protocol.rs:355-366
- **Cost:** a caller with `messages:send` can put tens of thousands of ids (up to the 1 MB body cap) into one read receipt sent to WhatsApp. When the list is empty the server itself caps the lookback at 100 (`SEEN_LOOKBACK`), so a cap of 100 on the explicit list costs Wavely nothing.
- **Fix:** refuse more than 100 `messageIds` with `400`.
- **Guard:** a test in `tests/sending/` posting 101 ids and expecting `400`.

## Noted, lower value

- `dead_letters` has no retention and sits outside the 1 GB outbox cap. It is alarmed by `FastwaDeadLetters` and `FastwaDiskHigh` (deploy/alerts.yml:23-44), so it is watched, not bounded. crates/fastwa-store/src/outbox.rs:383-412

- `sends` startup recovery `WHERE state = 'pending'` has no index on `state`: one scan of about 3M rows (7 days at 5 sends/s) per boot. crates/fastwa-store/src/sends.rs:140-146

- The store writer queue is an unbounded `std::sync::mpsc::channel`. Depth is bounded only by concurrent awaiting callers, which contradicts "Bounded everything" (docs/design.md:88). crates/fastwa-store/src/writer.rs:26

- No lock on the data directory: two processes on one volume would both drive the same sessions and outbox. Wavely runs `update-stop-first`, so this is latent. crates/fastwa-server/src/main.rs:136

- `PresenceBook::record` scans up to 1,000 chats per session under one mutex shared by every session, on each presence event. crates/fastwa-core/src/presence.rs:49-57

- The webhook sender's per-session `buckets` map is never pruned for deleted sessions. Small: bounded by the sessions seen since start. crates/fastwa-server/src/webhooks.rs:259-264

- `last_backup_at` runs `MAX(at) … WHERE action = ?` with no index on `action` on every scrape. `audit` is small and swept at 90 days. crates/fastwa-store/src/metrics.rs:37-48

- `sent_today` is a read routed through the writer thread. crates/fastwa-store/src/keys.rs:328-339

## Probed and clean

- S1 — process memory (`AuthState` maps, `PresenceBook`, `QrSlots`, `PendingOutbox`, webhook buckets): each describes this worker's own sessions and store. Workers share no data and Wavely places each session on one worker, so a second worker never needs another's state. The daily send cap is in SQLite (`key_sends`), and keys are per worker.

- S2 — `main.rs:186-203` loops (send-key sweep, held-event release, files sweep, audit sweep, capacity watcher, webhook sender): one process per data volume, so nothing runs twice.

- S3 — `audit` list (MAX_LIMIT 1000, keyset on `id`), dead-letter list (1000), recent messages (100), sessions list (bounded by sessions on the worker), media body caps (`DefaultBodyLimit`, multipart declared-size check), JSON depth 32.

- S5 — `audit` swept at 90 days, `sends` at 7 days through `sends_by_age`, `inbound_files` every 30 s through `inbound_files_by_expiry`, `key_sends` pruned per send, outbox delivered rows compacted at 7 days and at 1 GB, `recent_messages` swept at 7 days (cost filed as D-03).

- S7 — one writer plus four reader SQLite connections per process, no network database. The webhook `ureq::Agent` targets one host. There is no server connection ceiling to exceed.

## Not applicable

- S4 — the only client is Wavely, which receives one webhook per event on one URL per session. No socket or tab fan-out exists. The 200 ms idle poll is tracked.
