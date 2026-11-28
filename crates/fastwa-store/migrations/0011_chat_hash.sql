DROP TABLE outbox;
DROP TABLE dead_letters;

CREATE TABLE outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session TEXT NOT NULL,
    chat BLOB NOT NULL,
    event TEXT NOT NULL,
    event_id TEXT NOT NULL,
    body BLOB NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    due_at INTEGER NOT NULL,
    enqueued_at INTEGER NOT NULL,
    delivered_at INTEGER,
    UNIQUE (session, event_id)
) STRICT;

CREATE INDEX outbox_pending_by_chat ON outbox (session, chat, seq) WHERE delivered_at IS NULL;

CREATE TABLE dead_letters (
    seq INTEGER PRIMARY KEY,
    session TEXT NOT NULL,
    chat BLOB NOT NULL,
    event TEXT NOT NULL,
    event_id TEXT NOT NULL,
    body BLOB NOT NULL,
    attempts INTEGER NOT NULL,
    enqueued_at INTEGER NOT NULL
) STRICT;
