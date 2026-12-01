# Performance — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed query shapes, writer-held jobs, per-event repeated work and index use against the soak load in `docs/operations.md:142` (300 sessions, 20 inbound events and 5 sends a second per worker). The debt sits on the single writer thread and the outbox: the recurring statements that run there (compaction, the `due` poll, the hourly sweeps) are unindexed or wider than they need to be, and the compaction reads every outbox row twice a minute while every inbound acknowledgement waits behind it. Plan checks were run against the migrated schema in a scratch SQLite database; they confirmed the compaction scan and settled the `due` finding downward (see the appendix).

## Findings

### P-01 — Outbox compaction runs two full-table scans on the single writer thread every minute

- **Severity:** high · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `P3:crates/fastwa-store/src/outbox.rs:Outbox::compact`
- **Evidence:** crates/fastwa-store/src/outbox.rs:383-412, crates/fastwa-server/src/webhooks.rs:22, crates/fastwa-server/src/webhooks.rs:186-192, crates/fastwa-store/migrations/0011_chat_hash.sql:18, crates/fastwa-store/src/writer.rs:88-99, crates/fastwa-core/src/webhooks.rs:18-19
- **Cost:** Every 60 s the webhook sender sends `compact` as one writer job. The job runs `DELETE FROM outbox WHERE delivered_at IS NOT NULL AND delivered_at < ?1`, and no index can serve it: the only secondary index is partial `WHERE delivered_at IS NULL`. Then `SELECT COALESCE(SUM(length(body)),0) + COUNT(*) * 256 FROM outbox` reads every row. Both scans run inside the writer's transaction. At the planned rate the table holds about 4.2M rows once the cap is reached, so each minute starts two scans of millions of rows. During those scans no inbound batch is committed, so WhatsApp's delivery receipts wait. The send ledger and Signal state writes wait too. The design wants a receipt to wait only for its own group commit (`docs/design.md` R6). Checked at sweep time: EXPLAIN QUERY PLAN over the 15 migrations (SQLite 3.42.0, scratch database) gives `SCAN outbox` for the delete and for the `SUM`, and `SEARCH outbox USING INDEX outbox_delivered` once the proposed index exists. Scalability and Database found the same scans.
- **Complexity:** O(n) scan ×2 per minute on the writer, n = outbox rows ≤ ~4.2M (1 GB / 256 B) → O(log n + d), d = rows deleted, with a size counter kept in memory.
- **Fix:** Keep the outbox byte total in memory, the same way `PendingOutbox` keeps the pending map (`crates/fastwa-store/src/outbox.rs:31-72`). Load it once at open, add on insert and subtract on delivery or delete; this removes the `SUM/COUNT` scan. Add `CREATE INDEX outbox_delivered ON outbox (delivered_at) WHERE delivered_at IS NOT NULL` in a new migration. Delete in bounded chunks (`… WHERE seq IN (SELECT seq … ORDER BY delivered_at LIMIT 5000)`) across several writer jobs, so a single job never holds the writer for the whole sweep. The target schema in `04-database-target.md` adds the same two partial indexes and keeps the tombstones in `outbox`; a separate tombstone table was considered and left out because the partial indexes already keep the live set apart.
- **Guard:** a store test that seeds 200k delivered rows and asserts `EXPLAIN QUERY PLAN` of the compaction delete names `outbox_delivered`. A second test asserts the in-memory byte total equals `SUM(length(body)) + COUNT(*)*256` after mixed commit, delivered, dead-letter and replay calls.
- **Also seen by:** scalability, database.

### P-02 — The inbound durability hook commits once per message after the batch commit, worse than open-work records

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `P6:crates/fastwa-whatsapp/src/inbound.rs:commit_inbound_with`
- **Evidence:** crates/fastwa-whatsapp/src/inbound.rs:158-161, crates/fastwa-whatsapp/src/inbound.rs:180-182, crates/fastwa-store/src/recent.rs:15-38, crates/fastwa-store/src/writer.rs:88-99
- **Cost:** After `commit_held` commits the batch, the hook awaits `record_event` once per received message in sequence. Each call is its own writer job: one `INSERT OR REPLACE` into `recent_messages`. The library waits for the hook before it sends WhatsApp the delivery receipt. A batch of k messages therefore costs k+1 serial commits, each at least 5 ms plus an fsync. `docs/open-work.md:61` records "two commits". During an offline flood (`docs/design.md:251`) a 50-message batch holds its ack for over 250 ms.
- **Complexity:** O(k) serial commits per inbound batch, k = batch size (bounded only by the library) → O(1): the recent-id rows go into the same writer job as the outbox batch.
- **Fix:** Build the `recent_messages` rows before the commit and write them in `PreparedCommit::write_keys` in the same transaction. This also removes the crash gap that open-work describes. If the port must stay separate, add a `MessageStore::record_many` that writes one multi-row insert.
- **Guard:** an inbound test with a counting store that calls `commit_inbound` with a 20-message batch and asserts exactly one writer job.

### P-03 — The `due` poll reads every pending row and decrypts up to 32 per session on every wake

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `P8:crates/fastwa-store/src/outbox.rs:Outbox::due`
- **Evidence:** crates/fastwa-server/src/webhooks.rs:193-196, crates/fastwa-server/src/webhooks.rs:209-257, crates/fastwa-store/src/outbox.rs:286-319, crates/fastwa-store/src/outbox.rs:193-211, crates/fastwa-core/src/webhooks.rs:9, crates/fastwa-server/src/webhooks.rs:244-249, crates/fastwa-core/src/webhooks.rs:21-22, docs/open-work.md:128-133
- **Cost:** `due(now, MAX_IN_FLIGHT)` returns up to 32 heads of chats per session, across all sessions: up to 9,600 rows at 300 sessions. `entry_from` opens (AES-GCM) the body of every row before `launch` looks at it. `launch` then drops every row already in flight (`!in_flight.contains_key`) and stops at the first missing permit (`return launched`). At most 32 deliveries can run in total, so at most 32 rows of the read are ever used. During a backlog, for example after a Wavely outage, all 32 slots stay busy. Every finished delivery calls `wake()`, which reruns the whole read and decrypt. The window subquery `SELECT o.*` also carries every due head row's sealed body through its sort. With `temp_store = MEMORY` (`crates/fastwa-store/src/db.rs:46`) that sort lives in the 384M container's RAM. Checked at sweep time: EXPLAIN QUERY PLAN of the `due` statement over the migrated schema gives `SCAN o USING INDEX outbox_pending_by_chat` with a correlated `SEARCH outbox USING INDEX outbox_pending_by_chat (session=? AND chat=?)` per row and two temp b-trees, so a poll reads pending rows only and never the 7 days of delivered rows, and `due_at` is filtered after the read because no index leads on it. The cost per poll is O(p) in pending rows, small when idle and large in a backlog: an hour's Wavely outage at soak load leaves about 72,000 events, and each finished delivery wakes a full re-read. The drain still finishes (a poll launches up to 32, against 20 inbound events a second), so the cost is a CPU spike on a 1.0-CPU container that also serves 300 live sessions. `docs/open-work.md:128-133` records the 200 ms idle poll and the 32-per-session cap, not the per-wake decrypt.
- **Complexity:** per wake O(p log p) rows read, p = pending rows (up to about 4M at the 1 GB cap), plus O(h) decrypts, h = due chat heads <= 32 * s <= 9,600 → O(log p + f), f = free permits <= 32
- **Fix:** Pass the free permit count and the in-flight `seq` set into the query, or select only `seq, session, chat` in the window step. Decrypt bodies only for the rows `launch` will start: select ids first, then `entry_from` for at most `free permits` rows. Cap the per-session number at the free permit count, not at `MAX_IN_FLIGHT`. Add `CREATE INDEX outbox_due ON outbox (due_at, seq) WHERE delivered_at IS NULL` (its plan for the due predicate is `SEARCH outbox USING INDEX outbox_due (due_at<?)`) and read the chat heads from `outbox_pending_by_chat` first, joining back by `seq`, so a poll touches only rows that are due.
- **Guard:** a webhooks test with a fake clock, 50 sessions × 40 pending chats and a receiver that never answers. It counts `open_secret` calls (or rows returned by `due`) per wake and asserts the count is ≤ 32. Plus a store test that asserts `EXPLAIN QUERY PLAN` of `due` contains no `SCAN` of `outbox` without an index.
- **Also seen by:** scalability.

### P-04 — Each webhook delivery reads the session row and network row again and reparses the config

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `P7:crates/fastwa-server/src/webhooks.rs:WebhookSender::target`
- **Evidence:** crates/fastwa-server/src/webhooks.rs:266-295, crates/fastwa-store/src/sessions.rs:130-162, crates/fastwa-store/src/sessions.rs:214-228
- **Cost:** Every event first does a synchronous read of `session_network` on an async worker thread, with up to 3 AES-GCM opens for proxy and HMAC keys. It then reads the session through `spawn_blocking` and parses the whole `config` JSON to find `webhooks[0].events` and `metadata`. At about 20 events/s that is about 40 reader checkouts/s and 20 JSON parses/s. The answer is the same for every event of a session until a session update changes it.
- **Complexity:** O(e) store reads and parses, e = events delivered → O(u), u = session updates, with a per-session target cache that the update route invalidates.
- **Fix:** Cache `Target` per session in the sender. Invalidate it from the session update, webhook key rotation and delete routes, which already call through `AppState`. The 30 s TTL of the auth cache is a precedent.
- **Guard:** a webhooks test that counts store reads while 100 events of one session are delivered and asserts the count is ≤ 2.

### P-05 — Every file download first queues a write job on the writer

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `P7:crates/fastwa-server/src/files.rs:Files::open`
- **Evidence:** crates/fastwa-server/src/files.rs:96-109, crates/fastwa-server/src/files.rs:110-120, crates/fastwa-server/src/files.rs:183-189
- **Cost:** `open` awaits `self.sweep()`, a `DELETE … RETURNING` writer job, before it looks up the token. Every `GET /api/files/{token}` therefore waits at least the 5 ms group-commit window plus an fsync. `maintain` already sweeps every 30 s, and `inbound_file` filters `expires_at > now` on its own (`crates/fastwa-store/src/files.rs:79-101`), so the sweep adds nothing to correctness.
- **Fix:** Drop the `self.sweep().await` call from `open`. Leave expiry to `maintain` and the query's `expires_at` filter.
- **Guard:** a files test that counts store writes during one `GET /api/files/{token}` and asserts 0.

## Noted, lower value

- P6 · send path commits `ledger.finish` and `remember_sent` as two serial writer jobs after the network call. Merge them into one job to save about 5 ms plus an fsync per send. crates/fastwa-core/src/messages.rs:183-187

- P13 · `SignalState::list` with a prefix and the `DeletePrefix` op use `substr(key, 1, length(?3)) = ?3`, which defeats a range seek on `key` inside `(session, kind)`. A `key >= ?3 AND key < ?3 || x'ff'` range would seek instead. Only group sender-key and mutation-MAC paths use a prefix. crates/fastwa-store/src/signal.rs:43-46, crates/fastwa-store/src/signal.rs:115-117

- P7 · `ByteLru::remove_prefix` walks every cache entry (up to 64 MB of entries for all sessions) under the global cache mutex, on each `DeletePrefix` and each `clear`. crates/fastwa-store/src/cache.rs:79-88

- P7 · `outbox_events` builds every held media event's JSON a second time to test `inserted.contains`. crates/fastwa-whatsapp/src/inbound.rs:149-166

- P8 · dead-letter replay loads every held `seq`, filters with `Vec::contains` (O(n·m)) and runs two statements per row in one writer job. Run as one `INSERT … SELECT … WHERE seq IN (…)` plus one `DELETE`. crates/fastwa-store/src/dead.rs:69-108

- P2 · `dead_letters` list and replay filter on `session` with no index, but the table is small and bounded by operator replay. crates/fastwa-store/src/dead.rs:36-38, crates/fastwa-store/migrations/0011_chat_hash.sql:20-29

- P7 · `FileSpool::append` holds the process-wide spool mutex while it seals and writes each 64 KB chunk, so uploads and inbound downloads serialize on it. Each hold is short; the cost is unmeasured. crates/fastwa-server/src/spool.rs:205-218, crates/fastwa-server/src/spool.rs:44-61

- P7 · the streamed media upload calls `spawn_blocking` once for each multipart chunk the body yields. crates/fastwa-server/src/media.rs:236-243, crates/fastwa-server/src/media.rs:159-168

## Probed and clean

- P1 — `GET /api/sessions` builds each row from `store.list()` plus in-memory state, with no per-row store call (crates/fastwa-server/src/sessions.rs:355-375). Metrics read session counts and outbox stats from memory (crates/fastwa-server/src/metrics.rs:105-121). The per-event webhook reads are filed as P-04.

- P4 — `recent` selects `id, from_me, at` only (crates/fastwa-store/src/recent.rs:51-54). The dead-letter list leaves out `body` (crates/fastwa-store/src/dead.rs:37). The `due` window width is filed as P-03.

- P5 — writer jobs are closures over SQLite only (crates/fastwa-store/src/writer.rs). No network call runs inside a transaction. The `turns` lock and the spool mutex hold only store or disk work, no network. The webhook POST runs outside any lock (crates/fastwa-server/src/webhooks.rs:355-360).

- P9 — the webhook `ureq::Agent` is built once in `WebhookSender::new` (crates/fastwa-server/src/webhooks.rs:135-149). The proxy agent is built once per session start (crates/fastwa-whatsapp/src/proxy.rs:80-97), and the MCP agent once (crates/fastwa-mcp/src/api.rs:43-50).

- P12 — no `OFFSET`, `.skip` or page number on any store path. Audit pages by `id < before` keyset (crates/fastwa-store/src/audit.rs:29-31).

- P14 — no query joins two one-to-many relations, and no `DISTINCT` over a join.

- P15 — the one correlated subquery, `seq = (SELECT MIN(seq) …)` in `due`, is served by `outbox_pending_by_chat (session, chat, seq)` at O(log p) per row (crates/fastwa-store/src/outbox.rs:291-293, crates/fastwa-store/migrations/0011_chat_hash.sql:18).

- P16 — no `count() > 0` existence checks. `IN (…)` lists are subqueries with a `LIMIT` (crates/fastwa-store/src/outbox.rs:403-405). No `NOT IN`.

- P17 — the streamed media send writes multipart chunks to the encrypted spool and never buffers the whole file (crates/fastwa-server/src/media.rs:233-243). `GET /api/files/{token}` streams 64 KB pieces through a bounded channel (crates/fastwa-server/src/files.rs:199-252). Inbound downloads stream into the spool (crates/fastwa-whatsapp/src/media.rs:205-251).

## Not applicable

- P10, P11 — retired probe IDs.
