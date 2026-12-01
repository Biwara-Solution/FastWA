CREATE TABLE inbound_files_v2 (
    token_hash BLOB PRIMARY KEY,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    chat_hash BLOB NOT NULL,
    spool_id INTEGER NOT NULL,
    sealed_key BLOB NOT NULL,
    mimetype TEXT NOT NULL,
    length INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
) STRICT;
INSERT INTO inbound_files_v2 (token_hash, session, chat_hash, spool_id, sealed_key, mimetype,
                              length, expires_at_ms)
SELECT token_hash, session, chat_hash, spool_id, sealed_key, mimetype, length, expires_at
FROM inbound_files;
DROP TABLE inbound_files;
ALTER TABLE inbound_files_v2 RENAME TO inbound_files;
CREATE INDEX inbound_files_by_expiry ON inbound_files (expires_at_ms);
