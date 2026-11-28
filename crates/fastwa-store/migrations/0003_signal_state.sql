CREATE TABLE signal_state (
    session TEXT NOT NULL,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    value BLOB NOT NULL,
    PRIMARY KEY (session, kind, key)
) STRICT, WITHOUT ROWID;
