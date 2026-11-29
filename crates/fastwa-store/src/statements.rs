pub const OUTBOX_DUE: &str = "\
WITH heads AS (\
  SELECT session, MIN(seq) AS seq FROM outbox WHERE delivered_at IS NULL GROUP BY session, chat), \
due AS (\
  SELECT h.session AS session, h.seq AS seq, \
         ROW_NUMBER() OVER (PARTITION BY h.session ORDER BY h.seq) AS place \
  FROM heads h JOIN outbox o ON o.seq = h.seq \
  WHERE o.due_at <= ?1 AND h.seq NOT IN (SELECT value FROM json_each(?4))) \
SELECT seq, session, event, event_id, body, attempts, due_at, enqueued_at FROM (\
  SELECT o.seq AS seq, o.session AS session, o.event AS event, o.event_id AS event_id, \
         o.body AS body, o.attempts AS attempts, o.due_at AS due_at, \
         o.enqueued_at AS enqueued_at \
  FROM due JOIN outbox o ON o.seq = due.seq \
  WHERE due.place <= ?2 ORDER BY due.place, due.seq LIMIT ?3) ORDER BY seq";

pub const OUTBOX_DELIVERED_BEFORE: &str = "\
DELETE FROM outbox WHERE seq IN (\
  SELECT seq FROM outbox WHERE delivered_at IS NOT NULL AND delivered_at < ?1 \
  ORDER BY delivered_at LIMIT ?2) RETURNING length(body)";

pub const OUTBOX_OLDEST_DELIVERED: &str = "\
DELETE FROM outbox WHERE seq IN (\
  SELECT seq FROM outbox WHERE delivered_at IS NOT NULL ORDER BY delivered_at LIMIT ?1) \
RETURNING length(body)";

pub const RECENT_BEFORE: &str = "\
DELETE FROM recent_messages WHERE (session, chat, id) IN (\
  SELECT session, chat, id FROM recent_messages WHERE at < ?1 ORDER BY at LIMIT ?2)";

pub const SEND_STATUS: &str = "\
SELECT session, message_id, state, code, created_at FROM sends \
WHERE key_id = ?1 AND key = ?2 ORDER BY created_at DESC LIMIT 1";
