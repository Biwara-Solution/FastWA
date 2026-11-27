CREATE TABLE sends (
    key TEXT PRIMARY KEY,
    message_id TEXT NOT NULL,
    state TEXT NOT NULL,
    code INTEGER,
    created_at INTEGER NOT NULL,
    request BLOB
) STRICT;

CREATE INDEX sends_by_age ON sends (created_at);
