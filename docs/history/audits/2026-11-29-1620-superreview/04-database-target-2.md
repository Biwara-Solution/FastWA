# Database target — 2026-11-29 16:20 (part 2 of 2)

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

**`inbound_files`**

```sql
CREATE TABLE inbound_files (
    token_hash BLOB PRIMARY KEY,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat_hash BLOB NOT NULL,
    spool_id INTEGER NOT NULL,
    sealed_key BLOB NOT NULL,
    mimetype TEXT NOT NULL,
    length INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX inbound_files_by_expiry ON inbound_files (expires_at_ms);
CREATE INDEX inbound_files_by_session ON inbound_files (session);
```

- Foreign key plus `inbound_files_by_session`. The cascade removes the rows, not the spool files: session delete reads `spool_id` with `DELETE ... RETURNING` first and unlinks the files (D-01).

**`audit`**

```sql
CREATE TABLE audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL DEFAULT (CAST(strftime('%s', 'now') AS INTEGER) * 1000),
    key_id TEXT NOT NULL,
    action TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT ''
) STRICT;
```

- Shape unchanged; `at` is renamed `at_ms` for the one-unit rule (D-06). Cold and small, so no index.

Tables left as they are: `meta` (a few key-value rows read by key; the export hold moving into its own `session_holds` table is already tracked in `docs/open-work.md`).

## Index map

| index | the reads it serves | new, kept or removed |
|---|---|---|
| `outbox_pending_by_chat (session, chat, seq) WHERE delivered_at_ms IS NULL` | the per-chat head subquery and the chat ordering lane | kept |
| `outbox_due (due_at_ms, seq) WHERE delivered_at_ms IS NULL AND held = 0` | the ready set of the `due` poll: `SEARCH outbox USING INDEX outbox_due (due_at_ms<?)` | new |
| `outbox_delivered (delivered_at_ms) WHERE delivered_at_ms IS NOT NULL` | compaction by age and the oldest-first trim under the cap: `SEARCH ... USING COVERING INDEX outbox_delivered` | new |
| `UNIQUE (session, event_id)` on `outbox` | inbound dedupe, and the session cascade | kept |
| `dead_letters_by_session (session, seq)` | list and replay by session, session cascade | new |
| `dead_letters_by_age (dead_at_ms)` | the retention sweep | new |
| `sends` primary key `(session, key_id, key)` | `begin` probe, session cascade | kept, reordered |
| `sends_by_key (key_id, key, created_at_ms)` | the status route: `SEARCH sends USING INDEX sends_by_key (key_id=? AND key=?)` | new |
| `sends_by_age (created_at_ms)` | the hourly sweep | kept |
| `recent_messages` primary key | point probe, session cascade | kept |
| `recent_messages_by_time (session, chat, at_ms)` | `recent` newest first | kept |
| `recent_messages_by_age (at_ms)` | the hourly sweep: `SEARCH ... USING COVERING INDEX recent_messages_by_age (at<?)` | new |
| `inbound_files_by_expiry (expires_at_ms)` | expiry sweep and the live listing | kept |
| `inbound_files_by_session (session)` | session cascade | new |
| `api_key_sessions_by_session (session)` | session cascade, and the question which keys reach a session | new |
| `signal_state` primary key | point get; prefix range `key >= ? AND key < ? \|\| char(1114111)` | kept |
| none | no existing index is removed: each one serves a read (probe D4 clean) | removed: none |

## Hardening

Practice the target adopts that costs nothing measurable today, listed here and not ranked.

- Name every constraint, so a violation says which rule it broke.

- `PRAGMA foreign_keys = ON` on the writer and on all four readers (it is a per-connection setting).

- `PRAGMA optimize` on a timer and at close, so the planner has statistics as the tables grow; nothing runs `ANALYZE` today.

- `PRAGMA auto_vacuum = INCREMENTAL` with `incremental_vacuum` after compaction, so a drained outbox returns pages to the volume (`docs/operations.md:126`).

- `quick_check` at open and the full `integrity_check` on `restore` and in a background task (S-03).

- Snapshots with `VACUUM INTO` instead of a page copy (M-01).

- One name for the chat hash column: `chat` in `outbox` and `recent_messages`, `chat_hash` in `inbound_files`.

- `api_keys.kind` (`admin`, `scoped`) in place of the empty-salt sentinel that tells an Argon2 admin hash from an HMAC-keyed scoped key.

- A test pinning the SHA-256 of `0001` to `0015`, so a shipped migration never changes.

## Migration

SQLite cannot add a foreign key or a `CHECK` to an existing table with `ALTER TABLE`; the documented route is to create the new table, copy, drop the old one and rename (https://www.sqlite.org/lang_altertable.html, section 7), with `PRAGMA foreign_keys = OFF` around it and `PRAGMA foreign_key_check` before the commit. `CREATE INDEX` is not online here: it holds the single writer for the build. Both facts set the shape below. Migrations run in `Store::open` at every start, forward-only, one transaction each (`crates/fastwa-store/src/db.rs:62-81`), and an older build refuses a newer schema (`SchemaTooNew`), so the rollback of every phase that touches the schema is the snapshot taken just before it (K-04). Wavely deploys one worker at a time, stop first. Total length: about ten releases, because each large-table rebuild ships alone and is rehearsed on a restored copy first.

**Phase 0 — guards (no schema change; days)**

- Ships: the SHA-256 pin of shipped migrations; a populated-store upgrade test at version N-1 (G-06); `EXPLAIN QUERY PLAN` assertions for `due`, compaction, the recent sweep, the status lookup and the signal prefix statements; a test that walks `sqlite_schema` and asserts a deleted session leaves no row in any table with a `session` column (D-01).
- Unblocks: every later phase has a test that fails on the old shape and passes on the new. Verify: the plan tests fail today. Rollback: none needed.

**Phase 1 — additive indexes and statement fixes (one release; one restart window per worker)**

- Ships: migration `0016` with `outbox_due`, `outbox_delivered`, `recent_messages_by_age`, `sends_by_key`; the in-memory outbox byte total and chunked deletes (P-01); the `due` rewrite (P-03); the chunked recent sweep (D-03). Nothing is rebuilt.
- Duration: the partial indexes build in seconds; `recent_messages_by_age` reads about 15M rows and `sends_by_key` about 3M, which the rehearsal on a restored snapshot measures, and the build blocks the writer while it runs, so it belongs in the restart the deploy already needs. Unblocks: the writer stalls behind compaction and the hourly sweep end. Verify: plan tests green; `fastwa_*` series unchanged; writer queue depth. Rollback: restore the pre-upgrade snapshot on the previous digest.

**Phase 2 — session delete removes what the session owns (one release; code plus a one-time cleanup)**

- Ships: `SessionStore::delete` removes every session-scoped row in one write and unlinks the spool files (D-01), without relying on `logout`; a migration that deletes rows whose session no longer exists (the leftovers, counted in one log line with no names). The cleanup is destructive and intended: it removes key material of numbers the operator already deleted.
- Unblocks: foreign keys in phase 3 have no orphans to refuse. Verify: the schema-walk test; row counts before and after. Rollback: the snapshot; the removed rows are not coming back, which is the point.

**Phase 3 — rebuild the small tables (one release; seconds)**

- Ships: `sessions`, `api_keys` with `api_key_sessions`, `key_sends` and `dead_letters` rebuilt as in the target (CHECKs, history columns, unit suffix, foreign keys), each in its own transaction with `foreign_key_check`; `dead_at_ms` back-filled from `enqueued_at`. `PRAGMA foreign_keys = ON` is switched on only after the last child table has its key.
- Verify: counts and a checksum of the key columns against the copy. Rollback: snapshot.

**Phase 4 — rebuild the large tables, one per release (weeks)**

- Order: `signal_state` (foreign key), `sends` (primary key reorder, CHECKs), `outbox` (`held`, nullable `chat`, millisecond names; `seq` copied as is and `sqlite_sequence` restored so replayed dead letters never collide), then `recent_messages`.
- `recent_messages` expires in 7 days, so it expands and contracts instead of copying 15M rows at a start: the release creates the new table and writes both, the next release reads the new one once 7 days have passed, and a third drops the old. Each earlier rebuild is a single-transaction copy at start, sized by the rehearsal, which must stay inside the design's 10-minute full-restart target (`docs/design.md:19`).
- Verify per table: row counts, the plan tests, and a `fastwa restore` of a snapshot taken after the release. Rollback: the snapshot taken before it.

**Phase 5 — vacuum and hardening (one release; the irreversible step, last)**

- Ships: `auto_vacuum = INCREMENTAL` with one `VACUUM` at that start (it needs free disk equal to the database and holds the writer for minutes, so the listener stays unbound), `PRAGMA optimize`, `quick_check` at open, `VACUUM INTO` snapshots. The `VACUUM` is the only step that cannot be undone in place; everything before it can be abandoned by restoring a snapshot.

## Not changed

- **Engine and file layout.** SQLite per worker, one writer, group commit: chosen in `docs/design.md:159`, a `fits` verdict, and the volumes above (a few GB, 20 inbound events a second) are far below what it carries. No partitioning, no archive table, no read replica.
- **A separate tombstone table for delivered events.** Considered; the partial indexes make it unnecessary at this volume. Reopen if the live outbox stays small while the file keeps growing and `VACUUM INTO` snapshots do not fix the backup size.
- **Per-session scope of idempotency keys.** `sends` stays unique per `(session, key_id, key)`; Wavely's key is unique per caller, so a `(key_id, key)` primary key would be a product decision this sweep has no basis to make.
- **The snapshot format Wavely stores.** It is an opaque SQLite file Wavely posts back to `restore`; a schema bump changes its version, not its handling.
- **`audit`, `meta`, `key_sends` shapes.** Cold or tiny; only the unit rename touches `audit`.
