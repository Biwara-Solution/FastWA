CREATE TABLE inbound_files (
    token_hash BLOB PRIMARY KEY,
    session TEXT NOT NULL,
    chat_hash BLOB NOT NULL,
    spool_id INTEGER NOT NULL,
    sealed_key BLOB NOT NULL,
    mimetype TEXT NOT NULL,
    length INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX inbound_files_by_expiry ON inbound_files (expires_at);
