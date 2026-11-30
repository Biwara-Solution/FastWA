pub const OUTBOX_DUE: &str = "\
WITH heads AS (\
  SELECT session, MIN(seq) AS seq FROM outbox WHERE delivered_at_ms IS NULL GROUP BY session, chat), \
due AS (\
  SELECT h.session AS session, h.seq AS seq, \
         ROW_NUMBER() OVER (PARTITION BY h.session ORDER BY h.seq) AS place \
  FROM heads h JOIN outbox o ON o.seq = h.seq \
  WHERE o.held = 0 AND o.due_at_ms <= ?1 AND h.seq NOT IN (SELECT value FROM json_each(?4))) \
SELECT seq, session, event, event_id, body, attempts, due_at_ms, enqueued_at_ms FROM (\
  SELECT o.seq AS seq, o.session AS session, o.event AS event, o.event_id AS event_id, \
         o.body AS body, o.attempts AS attempts, o.due_at_ms AS due_at_ms, \
         o.enqueued_at_ms AS enqueued_at_ms \
  FROM due JOIN outbox o ON o.seq = due.seq \
  WHERE due.place <= ?2 ORDER BY due.place, due.seq LIMIT ?3) ORDER BY seq";

pub const OUTBOX_DELIVERED_BEFORE: &str = "\
DELETE FROM outbox WHERE seq IN (\
  SELECT seq FROM outbox WHERE delivered_at_ms IS NOT NULL AND delivered_at_ms < ?1 \
  ORDER BY delivered_at_ms LIMIT ?2) RETURNING length(body)";

pub const OUTBOX_OLDEST_DELIVERED: &str = "\
DELETE FROM outbox WHERE seq IN (\
  SELECT seq FROM outbox WHERE delivered_at_ms IS NOT NULL ORDER BY delivered_at_ms LIMIT ?1) \
RETURNING length(body)";

pub const DEAD_BEFORE: &str = "\
DELETE FROM dead_letters WHERE seq IN (\
  SELECT seq FROM dead_letters WHERE dead_at_ms < ?1 ORDER BY dead_at_ms LIMIT ?2)";

pub const RECENT_BEFORE: &str = "\
DELETE FROM recent_messages WHERE (session, chat, id) IN (\
  SELECT session, chat, id FROM recent_messages WHERE at < ?1 ORDER BY at LIMIT ?2)";

pub const RECENT_BEFORE_CURRENT: &str = "\
DELETE FROM recent_messages WHERE (session, chat, id) IN (\
  SELECT session, chat, id FROM recent_messages WHERE at_ms < ?1 ORDER BY at_ms LIMIT ?2)";

pub const RECENT_BEFORE_EXPANDING: &str = "\
DELETE FROM recent_messages_v2 WHERE (session, chat, id) IN (\
  SELECT session, chat, id FROM recent_messages_v2 WHERE at_ms < ?1 ORDER BY at_ms LIMIT ?2)";

pub const SENDS_BEFORE: &str = "\nDELETE FROM sends WHERE (session, key_id, key) IN (\n  SELECT session, key_id, key FROM sends WHERE created_at_ms < ?1 ORDER BY created_at_ms LIMIT ?2)";

pub const SEND_STATUS: &str = "\
SELECT session, message_id, state, code, created_at_ms FROM sends \
WHERE key_id = ?1 AND key = ?2 ORDER BY created_at_ms DESC LIMIT 1";

pub const CONTRACT_RECENT: &str = "DROP TABLE recent_messages;ALTER TABLE recent_messages_v2 RENAME TO recent_messages;DROP INDEX recent_messages_v2_by_time;DROP INDEX recent_messages_v2_by_age;CREATE INDEX recent_messages_by_time ON recent_messages (session, chat, at_ms);CREATE INDEX recent_messages_by_age ON recent_messages (at_ms);DELETE FROM meta WHERE key = 'recent_expanded_at_ms';";
