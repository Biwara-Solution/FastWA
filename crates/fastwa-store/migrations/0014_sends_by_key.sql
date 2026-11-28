DROP TABLE sends;

CREATE TABLE sends (
    key_id TEXT NOT NULL,
    session TEXT NOT NULL,
    key TEXT NOT NULL,
    message_id TEXT NOT NULL,
    state TEXT NOT NULL,
    code INTEGER,
    created_at INTEGER NOT NULL,
    request BLOB,
    PRIMARY KEY (key_id, session, key)
) STRICT;

CREATE INDEX sends_by_age ON sends (created_at);
