CREATE TABLE sends_v2 (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    key_id TEXT NOT NULL,
    key TEXT NOT NULL,
    message_id TEXT NOT NULL,
    state TEXT NOT NULL CONSTRAINT sends_state
        CHECK (state IN ('pending', 'sent', 'failed', 'unknown')),
    code INTEGER,
    created_at_ms INTEGER NOT NULL,
    request BLOB,
    PRIMARY KEY (session, key_id, key),
    CONSTRAINT sends_code CHECK ((state = 'failed') = (code IS NOT NULL))
) STRICT;
INSERT INTO sends_v2 (session, key_id, key, message_id, state, code, created_at_ms, request)
SELECT session, key_id, key, message_id, state, code, created_at, request FROM sends;
DROP TABLE sends;
ALTER TABLE sends_v2 RENAME TO sends;
CREATE INDEX sends_by_key ON sends (key_id, key, created_at_ms);
CREATE INDEX sends_by_age ON sends (created_at_ms);
