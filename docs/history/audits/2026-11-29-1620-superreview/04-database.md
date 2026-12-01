# Database — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed the SQLite schema (15 forward-only STRICT migrations, no foreign keys or CHECKs), its indexes against the queries that use them, and its lifecycle. One defect matters most: deleting a session does not delete the session's own rows. The rest are missing indexes on maintenance statements that run on the single writer, and catalogue, unit and history gaps that a table rebuild can close together. The target schema is in `04-database-target.md`.

## Findings

### D-01 — Deleting a session leaves its Signal keys, dead letters and send rows behind

- **Severity:** high · **Effort:** M · **Confidence:** confirmed · **Kind:** defect · **Status:** new
- **Fingerprint:** `D1:crates/fastwa-store/src/sessions.rs:SessionStore::delete`
- **Evidence:** crates/fastwa-store/src/sessions.rs:349-358, crates/fastwa-whatsapp/src/protocol.rs:276-287, crates/fastwa-server/src/sessions.rs:406-422, crates/fastwa-store/src/moves.rs:181, crates/fastwa-store/src/crypto.rs:76-78, crates/fastwa-store/migrations/0003_signal_state.sql:1-7, docs/api/sessions.md:118-120
- **Cost:** the store's delete removes only `recent_messages` and the `sessions` row. Signal state is cleared by `Protocol::logout`, but only after the unlink succeeds: `unlinked?` returns first on a failed unlink (protocol.rs:282-283). `DELETE /api/sessions/{name}` logs that failure as a warning and deletes anyway (sessions.rs:417-420), then answers 200. The account's identity keys, prekeys and Signal sessions stay in `signal_state`. Their AAD is `column\0session\0kind\0key` (crypto.rs:76-78), so they still decrypt under any later session of the same name. A `POST /api/v2/sessions/import` of that name then fails on the `signal_state` primary key, because `import_session` inserts without `ON CONFLICT` (moves.rs:181). A new session created under the name starts on the old device's keys. `dead_letters` rows of the session stay until somebody replays them and keep `FastwaDeadLetters` firing. Nothing in the schema states the parent: no table has a foreign key to `sessions`.
- **Fix:** one write in `SessionStore::delete` that removes every session-scoped row: `signal_state`, `dead_letters`, `sends`, `inbound_files` (returning `spool_id` so the spool files go too), `recent_messages`, the `export_hold:` meta row, and pending `outbox` rows with the `PendingOutbox` map adjusted. Clear the signal cache prefix as `SignalState::clear` does. Have `remove` stop relying on `logout` for the store cleanup. Target schema: `session` columns as `REFERENCES sessions(name) ON DELETE CASCADE` with `PRAGMA foreign_keys = ON` on the writer. SQLite cannot add a foreign key with `ALTER TABLE`, so this needs the rebuild procedure (create new table, copy, drop, rename) per table (https://www.sqlite.org/lang_altertable.html, section 7). The code fix is one write and sized M; the foreign-key form is phase 3 of the migration in `04-database-target.md`.
- **Guard:** a store test that fills every table with a `session` column (read from `pragma_table_info` over `sqlite_schema`), deletes the session, and asserts zero rows remain. Add a server test where `logout` fails and `DELETE /api/sessions/{name}` still leaves `signal_state` empty.
- **Also seen by:** events.

### D-02 — The send status lookup misses the primary key and scans every send the worker key made in 7 days

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D4:crates/fastwa-store/src/sends.rs:Idempotency::get`
- **Evidence:** crates/fastwa-store/src/sends.rs:123-138, crates/fastwa-store/migrations/0014_sends_by_key.sql:3-13, crates/fastwa-core/src/messages.rs:234-236, docs/design.md:141
- **Cost:** `GET /api/v2/sends/{key}` filters `key_id = ? AND key = ?`. The primary key puts `session` between the two, so SQLite can seek only on `key_id` and reads every row of that key. With no `ANALYZE` statistics, skip-scan is not available. Wavely sends every request under one worker key, so each lookup reads the whole 7-day ledger. Wavely's `wa-unconfirmed-resolve` calls this route for each send that timed out, so the cost lands when the worker is already slow. Uniqueness is per `(key_id, session, key)`, but the lookup is per `(key_id, key)` and returns the newest row. Two sessions that reuse one key give the status of whichever was written last. Checked at sweep time: EXPLAIN QUERY PLAN gives `SEARCH sends USING INDEX sqlite_autoindex_sends_1 (key_id=?)` plus `USE TEMP B-TREE FOR ORDER BY`, and `SEARCH sends USING INDEX sends_by_key (key_id=? AND key=?)` once the proposed index exists.
- **Complexity:** O(S) per lookup, S = sends of the key in 7 days. That is about 3M at 5 sends/s. With `(key_id, key)` leading an index it is O(log S).
- **Fix:** decide the scope the product means. Wavely's key (`<channel_outbound id>:<attempt fence>`) is unique per caller, so make the primary key `(key_id, key)` and keep `session` as a column. If per-session keys must stay, add `CREATE INDEX sends_by_key ON sends (key_id, key, created_at)`.
- **Guard:** an `EXPLAIN QUERY PLAN` test on the status query that requires `SEARCH sends USING … (key_id=? AND key=?)`.
- **Also seen by:** performance.

### D-03 — The recent-message sweep deletes by time with no index on time

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D17:crates/fastwa-store/src/recent.rs:MessageStore::sweep`
- **Evidence:** crates/fastwa-store/src/recent.rs:75-83, crates/fastwa-store/migrations/0007_recent_chat_hash.sql:3-12, crates/fastwa-core/src/messages.rs:259-264, crates/fastwa-server/src/sending.rs:22
- **Cost:** `DELETE FROM recent_messages WHERE at < ?1` runs every hour as one writer job. The only index leads on `(session, chat, at)`, so the delete scans the whole `WITHOUT ROWID` table, and every inbound commit waits behind it. Checked at sweep time: EXPLAIN QUERY PLAN gives `SCAN recent_messages USING COVERING INDEX recent_messages_by_time` (the whole index, because `at` is its third column) and `SEARCH ... recent_messages_by_age (at<?)` once the proposed index exists.
- **Complexity:** O(R) per hour, R = message ids kept for 7 days. At the soak rate (25 messages/s) that is about 15M rows. With an index on `at` it is O(k log R), where k is about R/168 rows expired per hour.
- **Fix:** `CREATE INDEX recent_messages_by_age ON recent_messages (at)`. Delete in bounded chunks (a loop of `DELETE … WHERE (session, chat, id) IN (SELECT session, chat, id FROM recent_messages WHERE at < ?1 LIMIT 5000)`) so one hour's expiry never holds the writer for long.
- **Guard:** the same query-plan test, covering every maintenance `DELETE`.
- **Also seen by:** performance, scalability.

### D-04 — Key session lists are JSON text, so a deleted session's name stays bound to every key that named it

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D14:crates/fastwa-store/migrations/0002_sessions_and_keys.sql:api_keys.sessions`
- **Evidence:** crates/fastwa-store/migrations/0002_sessions_and_keys.sql:10-16, crates/fastwa-store/migrations/0009_key_limits.sql:1, crates/fastwa-store/src/keys.rs:123-135, crates/fastwa-store/src/sessions.rs:349-358, crates/fastwa-server/src/scopes.rs:44, crates/fastwa-server/src/sessions.rs:367
- **Cost:** a scoped key's sessions are a JSON array parsed on every verify. The database cannot see the names, so deleting a session leaves its name in each key. A later session created under that name is reachable at once by every old key bound to the name, through the `bound(...)` routes. No query can answer "which keys can reach session X" without parsing every row.
- **Fix:** `api_key_sessions (key_id TEXT REFERENCES api_keys(id) ON DELETE CASCADE, session TEXT REFERENCES sessions(name) ON DELETE CASCADE, PRIMARY KEY (key_id, session)) WITHOUT ROWID`. `scopes` can stay JSON, since it is a small closed set read as a whole. Do the same for `recipients` if keys ever need a lookup by recipient.
- **Guard:** a test that deletes a session and asserts no key lists it.

### D-05 — Closed catalogues are free text with no CHECK, including the failed-needs-a-code rule

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D3:crates/fastwa-store/migrations/0014_sends_by_key.sql:sends.state`
- **Evidence:** crates/fastwa-store/migrations/0002_sessions_and_keys.sql:4, crates/fastwa-store/migrations/0014_sends_by_key.sql:8-9, crates/fastwa-store/src/sends.rs:19-26, crates/fastwa-store/src/sends.rs:28-44, crates/fastwa-store/src/sessions.rs:56-65
- **Cost:** the code writes only `pending|sent|failed|unknown`, and `failed` always with a code. A `failed` row with `NULL` code, or any other text, makes reads fail with `StoreCorrupt("send state is unreadable")`. The same holds for an unknown `status`, which breaks `resume` for every session. The tables are already `STRICT`, so a `CHECK` costs nothing.
- **Fix:** in the target rebuild, add `CHECK (state IN ('pending','sent','failed','unknown'))`, `CHECK ((state = 'failed') = (code IS NOT NULL))` and `CHECK (status IN ('STOPPED','STARTING','SCAN_QR_CODE','WORKING','FAILED'))`.
- **Guard:** a test that the CHECK list equals the serde names of `SessionStatus`.

### D-06 — Time columns use three units, and no column name says which

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D3:crates/fastwa-store/src/recent.rs:time-units`
- **Evidence:** crates/fastwa-core/src/messages.rs:262, crates/fastwa-store/src/recent.rs:21-27, crates/fastwa-store/src/keys.rs:310, crates/fastwa-store/src/keys.rs:344-345, crates/fastwa-store/migrations/0008_audit.sql:3, crates/fastwa-server/src/files.rs:99
- **Cost:** the 7-day sweep converts at the call site (`oldest_kept / 1000`). If one call site misses the conversion, the sweep deletes everything or nothing, and no type stops it.
- **Fix:** one unit (milliseconds) or a unit suffix on every time column (`at_ms`, `until_s`), moved into the target rebuild.
- **Guard:** a schema test that every time column name carries its unit.

### D-07 — Sentinel values in outbox columns: `due_at = i64::MAX` means "held", and an empty `chat` means "no chat"

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D2:crates/fastwa-store/src/outbox.rs:outbox.due_at`
- **Evidence:** crates/fastwa-store/src/outbox.rs:18, crates/fastwa-store/src/outbox.rs:116, crates/fastwa-store/src/outbox.rs:157-160, crates/fastwa-store/src/outbox.rs:184-186, crates/fastwa-store/src/outbox.rs:341-351
- **Cost:** every statement on `due_at` must know the sentinel. `retry_at` rewrites `due_at` with no `due_at <> HELD` and no `delivered_at IS NULL` guard. Every chatless event of a session shares the one empty-`chat` ordering lane, so one stuck event holds the others.
- **Fix:** `held INTEGER NOT NULL DEFAULT 0 CHECK (held IN (0,1))` beside a real `due_at`, and `chat BLOB` nullable, with the ordering subquery treating `NULL` as its own lane.
- **Guard:** a store test that `retry_at` on a held row leaves it held.

### D-08 — Signal-state prefix match uses `substr()` and cannot seek on `key`

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D5:crates/fastwa-store/src/signal.rs:DeletePrefix`
- **Evidence:** crates/fastwa-store/src/signal.rs:43-46, crates/fastwa-store/src/signal.rs:114-118, crates/fastwa-whatsapp/src/backend.rs:401, crates/fastwa-whatsapp/src/backend.rs:442, crates/fastwa-whatsapp/src/backend.rs:464
- **Cost:** `substr(key, 1, length(?3)) = ?3` uses the primary key only on `(session, kind)`, then reads every row of that kind. That covers sender-key devices per group and app-state mutation MACs per collection. Checked at sweep time: with `substr(key, 1, length(?3)) = ?3` the plan is `SEARCH signal_state USING PRIMARY KEY (session=? AND kind=?)`; with `key >= ?3 AND key < ?3 || char(1114111)` it is `SEARCH ... (session=? AND kind=? AND key>? AND key<?)`.
- **Complexity:** O(n) rows of the kind in the session, then O(log n + m) with a range predicate.
- **Fix:** `key >= ?3 AND key < ?3 || char(1114111)` (or `GLOB` with the prefix escaped), which the `(session, kind, key)` primary key serves. Keep the empty prefix as the plain `(session, kind)` scan.
- **Guard:** a query-plan test on both statements.
- **Also seen by:** performance.

### D-09 — Sessions, keys and dead letters keep no time of creation, change or failure, and a dead letter records no cause

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `D18:crates/fastwa-store/migrations/0002_sessions_and_keys.sql:sessions`
- **Evidence:** crates/fastwa-store/migrations/0002_sessions_and_keys.sql:1-16, crates/fastwa-store/migrations/0011_chat_hash.sql:20-29, crates/fastwa-store/src/outbox.rs:353-381, crates/fastwa-store/src/dead.rs:8-16, crates/fastwa-server/src/webhooks.rs:314-319, docs/operations.md:110-114
- **Cost:** an operator cannot tell when a key was made, when a session last changed status, or when and on what answer an event was dead-lettered. The dead-letter row keeps neither the move time nor the HTTP status. Operability found the same gap from the runbook side: a 4xx dead-letters at once and so does the 24-hour expiry, and the row keeps neither the last status nor the failure kind, so step 5 of the outbox runbook ('usually the signature or the clock') is a guess and a replay before the real cause is fixed fails again.
- **Fix:** `created_at` and `updated_at` on `sessions` and `api_keys`; `dead_at` and `last_status` on `dead_letters`, set in the `dead_letter` move. Also keep `last_status INTEGER` and `last_failure TEXT` (bounded kinds) on `outbox` and `dead_letters`, set in `retry_at` and `dead_letter` and returned by `GET /api/v2/webhooks/dead`.
- **Guard:** none needed beyond the schema test. A delivery test that answers `401` and asserts the listed dead letter shows `lastStatus: 401`.
- **Also seen by:** operability.

## Noted, lower value

- `Idempotency::pending` reads `WHERE state = 'pending'` with no index, a full scan of `sends` at each start and unseal (cold): crates/fastwa-store/src/sends.rs:140-146.

- Nothing runs `ANALYZE` or `PRAGMA optimize`, so the planner has no statistics as tables grow (grep over `crates/` is empty). Add `PRAGMA optimize` at close or hourly (https://www.sqlite.org/pragma.html#pragma_optimize).

- No `auto_vacuum` / `incremental_vacuum`: a drained outbox never returns space to the volume. docs/operations.md:126 states the effect but no record chooses it; crates/fastwa-store/src/db.rs:41-55.

- Compaction under the 1 GB cap deletes the oldest tombstones first, which shortens the inbound dedupe window exactly when the outbox is large: crates/fastwa-store/src/outbox.rs:401-406.

- Naming: the HMAC of a chat id is `chat` in `outbox` and `recent_messages` but `chat_hash` in `inbound_files`: crates/fastwa-store/migrations/0011_chat_hash.sql:7, crates/fastwa-store/migrations/0007_recent_chat_hash.sql:5, crates/fastwa-store/migrations/0012_inbound_files.sql:4.

- The compaction error is discarded with `let _ =` (filed as O-04): crates/fastwa-server/src/webhooks.rs:186-189.

- `api_keys.salt` empty means "HMAC-keyed scoped key" and non-empty means "Argon2 admin hash", so one `hash` column holds two algorithms: crates/fastwa-store/src/keys.rs:150-153, crates/fastwa-store/src/keys.rs:301-309.

- The audit set leaves out key create, rotate and revoke and session delete. docs/api/audit.md:3 chooses that set; passed to Access as a question, not filed.

## Probed and clean

- D4: each index serves a read. `outbox_pending_by_chat` serves `due` and the per-chat `MIN(seq)` (outbox.rs:286-294). `recent_messages_by_time` serves `recent` ordering (recent.rs:259-262). `sends_by_age` serves the sends sweep. `inbound_files_by_expiry` serves expiry and the live listing (files.rs:118-138). No duplicate or prefix indexes. The missing ones are filed as P-01, D-02 and D-03.

- D6: the daily send cap read-check-increment runs inside one writer job (keys.rs:341-368), and webhook key rotation swaps in SQL (sessions.rs:164-185).

- D7: every `SessionStatus` value is written through `put`/`set_status`. Every send state is written: `begin` writes `pending`, `finish` writes `sent|failed|unknown`, and `recover` writes `unknown` (crates/fastwa-core/src/messages.rs:238-256).

- D8: the `PendingOutbox` counter moves on commit, commit_held, delivered, dead_letter and replay, and is rebuilt from one query at open (outbox.rs:34-43, 222-252, 322-381; crates/fastwa-store/src/dead.rs:105-106).

- D9: each migration runs in its own transaction with the `user_version` bump, and a newer schema is refused (db.rs:62-81). Since 0002, changes are `ADD COLUMN` or drop-and-recreate before the first release (all 15 tagged in v0.1.0).

- D11: all writes go through one writer thread (crates/fastwa-store/src/writer.rs:88-117). Conditional updates guard `release` and `delivered` (outbox.rs:269-271, 327-328).

- D12: `PendingOutbox` and the signal LRU are derived and rebuilt at start. The single database file holds every source, and the snapshot uses the online backup API (backup.rs:66-82).

- D13: `outbox.seq` `AUTOINCREMENT` is needed, because replay reinserts a dead letter under its old `seq` (crates/fastwa-store/src/dead.rs:93-99), and a reused seq would collide. Other keys are on small tables or are `WITHOUT ROWID` composites matching their lookups.

- D15: `outbox UNIQUE (session, event_id)`, the `recent_messages` and `signal_state` primary keys and the `inbound_files.token_hash` primary key match how the code looks rows up. The `sends` scope mismatch is filed as D-02.

- D17: no foreign keys exist. The one join-like read (the `due` correlated subquery) is served by `outbox_pending_by_chat`.

## Not applicable

- D10: no generated code. Migrations are embedded by `include_str!`, and the 15-entry array matches the 15 files (db.rs:7-23).

- D16: one worker store serves one caller (Wavely's worker key). Sessions are not tenants with separate owners. Scoped-key reach is filed as D-04.

- D21: relational store.
