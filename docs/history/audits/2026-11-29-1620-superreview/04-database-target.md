# Database target — 2026-11-29 16:20 (part 1 of 2)

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Workload

The inventory is read from the store code and the soak figures in `docs/operations.md:142` (300 sessions, 20 inbound events and 5 sends a second per worker). Production holds dummy data today (`docs/open-work.md`, Phase 5), so every volume is planned, not measured; a measured figure replaces it when `wavely_fastwa1` and `wavely_fastwa2` carry real numbers.

| table | rows planned | writes | reads (predicate, sort, limit) | class |
|---|---|---|---|---|
| `outbox` | up to about 4.2M (1 GB cap at 256 B a row, delivered tombstones kept 7 days) | insert per inbound event and status change, batched in the writer's group commit; update on delivered, retry, release; delete on dead-letter and compaction | `due`: `delivered_at IS NULL AND due_at <= now`, per-chat `MIN(seq)`, at most 32 per session, every 200 ms idle and after each delivery; compaction: `delivered_at < t` and the byte total, every minute | hot (`due`), warm (compaction) |
| `recent_messages` | about 15M (25 messages a second for 7 days) | `INSERT OR REPLACE` per message | `recent`: `session = ? AND chat = ? ORDER BY at DESC, id DESC LIMIT n`; sweep `at < t` hourly | hot writes, warm reads |
| `sends` | about 3M (5 a second for 7 days) | insert per send, update on finish | status: `key_id = ? AND key = ?`, newest first; `begin` probe by full key; pending scan at start; sweep `created_at < t` hourly | warm |
| `signal_state` | thousands of rows per session, 300 sessions | upsert and delete per protocol operation, batched with the outbox | point get by key through the 64 MB LRU; prefix list and delete on `(session, kind, key prefix)` | hot |
| `inbound_files` | bounded by the spool quota and expiry | insert per inbound media, delete on expiry every 30 s | point read by `token_hash`; `expires_at` range | warm |
| `dead_letters` | small unless a receiver refuses | move from `outbox`, delete on replay | list by `seq` with optional `session`, `LIMIT`; `COUNT(*)` per scrape | cold |
| `sessions` | at most 300 | status and config updates | by `name`; list all | warm |
| `api_keys`, `key_sends` | a handful; one row per key per day | cap counter upsert per send | verify by `id` per request (cached 30 s) | hot, tiny |
| `audit` | operator actions, swept at 90 days | insert per audited action | keyset `id < ? ORDER BY id DESC LIMIT n`; `MAX(at) WHERE action = 'backup.export'` per scrape | cold |
| `meta` | a few rows | rare | by key | cold |

## Target schema

SQLite stays: one file per worker, one writer with group commit, four readers (verdict `fits`, `16-system-design-target.md`). The target is expressed in the engine's own migration language, as `STRICT` tables. Every table below is a source of truth in the worker's single file; the only derived state is `PendingOutbox` and the Signal LRU, both rebuilt at start (probe D12 clean). Each plan quoted here was checked with `EXPLAIN QUERY PLAN` on SQLite 3.42.0 in a scratch database; the engine that runs is the one `rusqlite`'s `bundled` feature compiles, so the same checks belong in the guard tests (phase 0).

**`sessions`**

```sql
CREATE TABLE sessions (
    name TEXT PRIMARY KEY,
    config TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('STOPPED', 'STARTING', 'SCAN_QR_CODE', 'WORKING', 'FAILED')),
    proxy BLOB,
    webhook_url TEXT,
    webhook_hmac_key BLOB,
    webhook_hmac_previous BLOB,
    webhook_hmac_previous_until_ms INTEGER,
    me BLOB,
    reason BLOB,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;
```

- `status` gains a `CHECK` equal to the `SessionStatus` serde names (D-05); `created_at_ms` and `updated_at_ms` answer when a session last changed (D-09); every instant is milliseconds and says so in its name (D-06). The table is the parent every session-scoped table references.

**`api_keys`**

```sql
CREATE TABLE api_keys (
    id TEXT PRIMARY KEY,
    salt BLOB NOT NULL,
    hash BLOB NOT NULL,
    scopes TEXT NOT NULL,
    recipients TEXT NOT NULL DEFAULT '[]',
    daily_send_cap INTEGER,
    previous_salt BLOB,
    previous_hash BLOB,
    previous_until_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;
```

- History columns (D-09); the session list leaves the row for `api_key_sessions` (D-04). `scopes` and `recipients` stay JSON text: each is a small closed set read whole, and no query asks which keys name a recipient.

**`api_key_sessions`**

```sql
CREATE TABLE api_key_sessions (
    key_id TEXT NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    PRIMARY KEY (key_id, session)
) STRICT, WITHOUT ROWID;
CREATE INDEX api_key_sessions_by_session ON api_key_sessions (session);
```

- A join table with both cascades, so deleting a session removes its name from every key and a later session of the same name starts unreachable (D-04).

**`key_sends`**

```sql
CREATE TABLE key_sends (
    key_id TEXT NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    sent INTEGER NOT NULL,
    PRIMARY KEY (key_id, day)
) STRICT;
```

- Unchanged shape; the foreign key removes a key's counters with the key.

**`signal_state`**

```sql
CREATE TABLE signal_state (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (session, kind, key)
) STRICT, WITHOUT ROWID;
```

- Shape unchanged. The foreign key makes `DELETE FROM sessions` remove the identity keys, prekeys and Signal sessions whatever the logout did (D-01). Prefix predicates become key ranges the primary key serves (D-08).

**`outbox`**

```sql
CREATE TABLE outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat BLOB,
    event TEXT NOT NULL,
    event_id TEXT NOT NULL,
    body BLOB NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    due_at_ms INTEGER NOT NULL,
    held INTEGER NOT NULL DEFAULT 0 CHECK (held IN (0, 1)),
    enqueued_at_ms INTEGER NOT NULL,
    delivered_at_ms INTEGER,
    last_status INTEGER,
    last_failure TEXT,
    UNIQUE (session, event_id)
) STRICT;
CREATE INDEX outbox_pending_by_chat ON outbox (session, chat, seq) WHERE delivered_at_ms IS NULL;
CREATE INDEX outbox_due ON outbox (due_at_ms, seq) WHERE delivered_at_ms IS NULL AND held = 0;
CREATE INDEX outbox_delivered ON outbox (delivered_at_ms) WHERE delivered_at_ms IS NOT NULL;
```

- Live rows and delivered tombstones stay in one table: the partial indexes below already keep the live set apart, so a separate tombstone table would add a second dedupe write for no read it makes cheaper (considered, left out). `held` and a nullable `chat` replace the `i64::MAX` and empty-blob sentinels, and the ordering subquery compares chats with `IS` so a NULL chat is its own lane (D-07). `last_status` and `last_failure` record why a retry was scheduled (D-09). `outbox_due` and `outbox_delivered` are the two missing indexes (P-01, P-03).

**`dead_letters`**

```sql
CREATE TABLE dead_letters (
    seq INTEGER PRIMARY KEY,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat BLOB,
    event TEXT NOT NULL,
    event_id TEXT NOT NULL,
    body BLOB NOT NULL,
    attempts INTEGER NOT NULL,
    enqueued_at_ms INTEGER NOT NULL,
    dead_at_ms INTEGER NOT NULL,
    last_status INTEGER,
    last_failure TEXT
) STRICT;
CREATE INDEX dead_letters_by_session ON dead_letters (session, seq);
CREATE INDEX dead_letters_by_age ON dead_letters (dead_at_ms);
```

- `dead_at_ms`, `last_status` and `last_failure` (D-09); the foreign key and `dead_letters_by_session` end the survival of a deleted session's bodies; `dead_letters_by_age` serves the retention sweep that `compact` gains (E-02).

**`sends`**

```sql
CREATE TABLE sends (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    key_id TEXT NOT NULL,
    key TEXT NOT NULL,
    message_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'sent', 'failed', 'unknown')),
    code INTEGER,
    created_at_ms INTEGER NOT NULL,
    request BLOB,
    PRIMARY KEY (session, key_id, key),
    CHECK ((state = 'failed') = (code IS NOT NULL))
) STRICT;
CREATE INDEX sends_by_key ON sends (key_id, key, created_at_ms);
CREATE INDEX sends_by_age ON sends (created_at_ms);
```

- The primary key leads with `session` so the cascade and the `begin` probe both seek; `sends_by_key` serves the status route, which today reads every send the key made in 7 days (D-02). The state and code `CHECK`s state the rule the reader already enforces by failing (D-05). The scope of a key stays per session, as today.

**`recent_messages`**

```sql
CREATE TABLE recent_messages (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat BLOB NOT NULL,
    id TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session, chat, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX recent_messages_by_time ON recent_messages (session, chat, at_ms);
CREATE INDEX recent_messages_by_age ON recent_messages (at_ms);
```

- `at` becomes `at_ms` (D-06); `recent_messages_by_age` serves the hourly sweep (D-03); the foreign key makes session delete clear it.
