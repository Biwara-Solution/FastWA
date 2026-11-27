INSERT INTO meta (key, value) VALUES ('key_mac_secret', randomblob(32));
DELETE FROM key_sends WHERE key_id <> 'admin';
DELETE FROM api_keys WHERE id <> 'admin';
