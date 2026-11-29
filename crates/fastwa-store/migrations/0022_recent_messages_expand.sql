CREATE TABLE recent_messages_v2 (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat BLOB NOT NULL,
    id TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session, chat, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX recent_messages_v2_by_time ON recent_messages_v2 (session, chat, at_ms);
CREATE INDEX recent_messages_v2_by_age ON recent_messages_v2 (at_ms);
INSERT INTO meta (key, value)
VALUES ('recent_expanded_at_ms', CAST(CAST(CAST(unixepoch('subsec') * 1000 AS INTEGER) AS TEXT) AS BLOB));
