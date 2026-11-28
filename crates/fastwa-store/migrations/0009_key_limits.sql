ALTER TABLE api_keys ADD COLUMN recipients TEXT NOT NULL DEFAULT '[]';
ALTER TABLE api_keys ADD COLUMN daily_send_cap INTEGER;
ALTER TABLE api_keys ADD COLUMN previous_salt BLOB;
ALTER TABLE api_keys ADD COLUMN previous_hash BLOB;
ALTER TABLE api_keys ADD COLUMN previous_until INTEGER;

CREATE TABLE key_sends (
    key_id TEXT NOT NULL,
    day INTEGER NOT NULL,
    sent INTEGER NOT NULL,
    PRIMARY KEY (key_id, day)
) STRICT;

ALTER TABLE sessions ADD COLUMN webhook_hmac_previous BLOB;
ALTER TABLE sessions ADD COLUMN webhook_hmac_previous_until INTEGER;
