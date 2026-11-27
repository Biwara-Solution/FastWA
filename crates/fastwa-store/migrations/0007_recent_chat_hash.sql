DROP TABLE recent_messages;

CREATE TABLE recent_messages (
    session TEXT NOT NULL,
    chat BLOB NOT NULL,
    id TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (session, chat, id)
) STRICT, WITHOUT ROWID;

CREATE INDEX recent_messages_by_time ON recent_messages (session, chat, at);
