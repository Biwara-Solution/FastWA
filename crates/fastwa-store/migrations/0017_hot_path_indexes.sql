CREATE INDEX IF NOT EXISTS outbox_due ON outbox (due_at, seq) WHERE delivered_at IS NULL;
CREATE INDEX IF NOT EXISTS outbox_delivered ON outbox (delivered_at) WHERE delivered_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS recent_messages_by_age ON recent_messages (at);
CREATE INDEX IF NOT EXISTS sends_by_key ON sends (key_id, key, created_at);
