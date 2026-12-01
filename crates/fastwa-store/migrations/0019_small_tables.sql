CREATE TABLE sessions_v2 (
    name TEXT PRIMARY KEY,
    config TEXT NOT NULL,
    status TEXT NOT NULL CONSTRAINT sessions_status
        CHECK (status IN ('STOPPED', 'STARTING', 'SCAN_QR_CODE', 'WORKING', 'FAILED')),
    proxy BLOB,
    webhook_url TEXT,
    webhook_hmac_key BLOB,
    webhook_hmac_previous BLOB,
    webhook_hmac_previous_until_ms INTEGER,
    me BLOB,
    reason BLOB,
    created_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    updated_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
) STRICT;

INSERT INTO sessions_v2 (name, config, status, proxy, webhook_url, webhook_hmac_key,
                         webhook_hmac_previous, webhook_hmac_previous_until_ms, me, reason)
SELECT name, config, status, proxy, webhook_url, webhook_hmac_key, webhook_hmac_previous,
       webhook_hmac_previous_until * 1000, me, reason
FROM sessions;

DROP TABLE sessions;
ALTER TABLE sessions_v2 RENAME TO sessions;

CREATE TRIGGER sessions_touched AFTER UPDATE ON sessions
WHEN NEW.updated_at_ms = OLD.updated_at_ms
BEGIN
    UPDATE sessions SET updated_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE name = NEW.name;
END;

CREATE TABLE api_keys_v2 (
    id TEXT PRIMARY KEY,
    salt BLOB NOT NULL,
    hash BLOB NOT NULL,
    scopes TEXT NOT NULL,
    recipients TEXT NOT NULL DEFAULT '[]',
    daily_send_cap INTEGER,
    previous_salt BLOB,
    previous_hash BLOB,
    previous_until_ms INTEGER,
    created_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    updated_at_ms INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
) STRICT;

INSERT INTO api_keys_v2 (id, salt, hash, scopes, recipients, daily_send_cap, previous_salt,
                         previous_hash, previous_until_ms)
SELECT id, salt, hash, scopes, recipients, daily_send_cap, previous_salt, previous_hash,
       previous_until * 1000
FROM api_keys;

CREATE TEMP TABLE key_session_pairs AS
SELECT k.id AS key_id, j.value AS session
FROM api_keys k, json_each(k.sessions) j
WHERE j.value IN (SELECT name FROM sessions);

DROP TABLE api_keys;
ALTER TABLE api_keys_v2 RENAME TO api_keys;

CREATE TRIGGER api_keys_touched AFTER UPDATE ON api_keys
WHEN NEW.updated_at_ms = OLD.updated_at_ms
BEGIN
    UPDATE api_keys SET updated_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE id = NEW.id;
END;

CREATE TABLE api_key_sessions (
    key_id TEXT NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    PRIMARY KEY (key_id, session)
) STRICT, WITHOUT ROWID;

INSERT INTO api_key_sessions (key_id, session) SELECT key_id, session FROM key_session_pairs;
DROP TABLE key_session_pairs;
CREATE INDEX api_key_sessions_by_session ON api_key_sessions (session);

CREATE TABLE key_sends_v2 (
    key_id TEXT NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    sent INTEGER NOT NULL,
    PRIMARY KEY (key_id, day)
) STRICT;
INSERT INTO key_sends_v2 (key_id, day, sent) SELECT key_id, day, sent FROM key_sends;
DROP TABLE key_sends;
ALTER TABLE key_sends_v2 RENAME TO key_sends;

CREATE TABLE dead_letters_v2 (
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
INSERT INTO dead_letters_v2 (seq, session, chat, event, event_id, body, attempts,
                             enqueued_at_ms, dead_at_ms)
SELECT seq, session, NULLIF(chat, x''), event, event_id, body, attempts, enqueued_at, enqueued_at
FROM dead_letters;
DROP TABLE dead_letters;
ALTER TABLE dead_letters_v2 RENAME TO dead_letters;
CREATE INDEX dead_letters_by_session ON dead_letters (session, seq);
CREATE INDEX dead_letters_by_age ON dead_letters (dead_at_ms);

ALTER TABLE audit RENAME COLUMN at TO at_ms;
