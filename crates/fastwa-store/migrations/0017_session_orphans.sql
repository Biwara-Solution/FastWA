DELETE FROM signal_state WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM outbox WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM dead_letters WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM sends WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM recent_messages WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM inbound_files WHERE session NOT IN (SELECT name FROM sessions);
DELETE FROM key_sends WHERE key_id NOT IN (SELECT id FROM api_keys);
