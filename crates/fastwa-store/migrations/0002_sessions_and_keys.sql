CREATE TABLE sessions (
    name TEXT PRIMARY KEY,
    config TEXT NOT NULL,
    status TEXT NOT NULL,
    proxy BLOB,
    webhook_url TEXT,
    webhook_hmac_key BLOB
) STRICT;

CREATE TABLE api_keys (
    id TEXT PRIMARY KEY,
    salt BLOB NOT NULL,
    hash BLOB NOT NULL,
    scopes TEXT NOT NULL,
    sessions TEXT NOT NULL
) STRICT;
