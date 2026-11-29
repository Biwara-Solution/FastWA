CREATE TABLE signal_state_v2 (
    session TEXT NOT NULL REFERENCES sessions (name) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (session, kind, key)
) STRICT, WITHOUT ROWID;
INSERT INTO signal_state_v2 (session, kind, key, value)
SELECT session, kind, key, value FROM signal_state;
DROP TABLE signal_state;
ALTER TABLE signal_state_v2 RENAME TO signal_state;
