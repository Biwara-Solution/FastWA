CREATE TABLE outbox_v2 (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat BLOB,
    event TEXT NOT NULL,
    event_id TEXT NOT NULL,
    body BLOB NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    due_at_ms INTEGER NOT NULL,
    held INTEGER NOT NULL DEFAULT 0 CONSTRAINT outbox_held CHECK (held IN (0, 1)),
    enqueued_at_ms INTEGER NOT NULL,
    delivered_at_ms INTEGER,
    last_status INTEGER,
    last_failure TEXT,
    UNIQUE (session, event_id)
) STRICT;
INSERT INTO outbox_v2 (seq, session, chat, event, event_id, body, attempts, due_at_ms, held,
                       enqueued_at_ms, delivered_at_ms)
SELECT seq, session, NULLIF(chat, x''), event, event_id, body, attempts,
       CASE WHEN due_at = 9223372036854775807 THEN enqueued_at ELSE due_at END,
       due_at = 9223372036854775807, enqueued_at, delivered_at
FROM outbox;
DELETE FROM sqlite_sequence WHERE name = 'outbox_v2';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'outbox_v2', seq FROM sqlite_sequence WHERE name = 'outbox';
DROP TABLE outbox;
ALTER TABLE outbox_v2 RENAME TO outbox;
CREATE INDEX outbox_pending_by_chat ON outbox (session, chat, seq) WHERE delivered_at_ms IS NULL;
CREATE INDEX outbox_due ON outbox (due_at_ms, seq) WHERE delivered_at_ms IS NULL AND held = 0;
CREATE INDEX outbox_delivered ON outbox (delivered_at_ms) WHERE delivered_at_ms IS NOT NULL;
