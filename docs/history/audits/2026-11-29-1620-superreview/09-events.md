# Events, queues and realtime — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

The outbox, its per-chat ordering and its dead-letter table are the event path; there are no sockets or inbound webhooks. Inbound events are committed before the receipt and deduped by id, which is the hard part. The gaps are the session loop discarding its own commit errors, dead letters that never expire, and presence events riding the durable ordered lane.

## Findings

### E-01 — Outbox commit errors in the session loop are discarded

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** defect · **Status:** new
- **Fingerprint:** `E1:crates/fastwa-core/src/sessions.rs:Sessions::queue`
- **Evidence:** crates/fastwa-core/src/sessions.rs:363-370, crates/fastwa-core/src/sessions.rs:266-275, crates/fastwa-core/src/sessions.rs:339-359, docs/open-work.md:25-29
- **Cost:** `queue` does `let _ = outbox.commit(...)`. Every `message.ack`, `presence.update` and `session.status` goes through it. open-work.md tracks loss on a *crash* between event and commit; this is worse: any `StoreError` (busy writer, disk at the 95% mark, sealed store) drops the event while the process stays healthy, and nothing is logged or counted. For `session.status` the store row already says `FAILED`/`WORKING` (`set_status` at :339) while Wavely never hears the change, so the dashboard shows a stale number state until Wavely's own reconcile poll; for acks, delivery ticks stay grey.
- **Fix:** return the commit result from `queue`; in `transition` write status, me, reason and the status event in one store transaction (an `Outbox::commit`-style method carrying the session row ops); in `run`, retry the commit with the existing `settle` backoff and `tracing::warn!` + a `fastwa_outbox_commit_failed_total` counter when it gives up.
- **Guard:** a test in `tests/sessions/` with a fake `Outbox` whose `commit` fails once, asserting the status event is committed on retry and the counter moves.

### E-02 — Dead letters have no retention, keep their sealed bodies and survive session deletion

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `E2:crates/fastwa-store/migrations/0011_chat_hash.sql:dead_letters`
- **Evidence:** crates/fastwa-store/migrations/0011_chat_hash.sql:20-29, crates/fastwa-store/src/dead.rs:69-108, crates/fastwa-store/src/sessions.rs:349-358, crates/fastwa-store/src/outbox.rs:383-412, docs/api/webhooks.md:107, docs/design.md:169
- **Cost:** rows leave `dead_letters` only by replay. `compact` touches `outbox` only, and deleting a session clears `recent_messages` and `sessions` but not its `outbox` or `dead_letters` rows. A dead letter keeps its sealed message body (text, media URL) indefinitely, so a removed number's message content stays on the worker and in every hourly backup Wavely keeps, against design.md:169 ("No message text is kept after that"). The table grows without a cap, and `FastwaDeadLetters` stays firing until someone replays rows whose session no longer exists. Operability and Cost add: the 1 GB outbox cap does not count this table, every row rides in each hourly backup (M-01), `FastwaDeadLetters` stays firing for a removed session, and the only way to empty the table is to replay to a receiver.
- **Fix:** delete a session's `dead_letters` (and undelivered `outbox`) rows in `SessionStore::delete`; add a retention (e.g. 7 days, as for delivered rows) to `compact` for dead letters. Count dead-letter bytes toward `OUTBOX_CAP_BYTES`, and add `DELETE /api/v2/webhooks/dead` with ids or session, audited.
- **Guard:** a store test that deletes a session and asserts zero rows in `outbox`/`dead_letters` for it; a compaction test for dead-letter age.
- **Also seen by:** operability, cost, database.

### E-03 — `presence.update` rides the durable, per-chat ordered outbox, so typing events are retried for 24 hours and queue ahead of messages

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `E1:crates/fastwa-core/src/events.rs:presence_events`
- **Evidence:** crates/fastwa-core/src/events.rs:318-350, crates/fastwa-store/src/outbox.rs:286-294, crates/fastwa-core/src/webhooks.rs:21-22, crates/fastwa-server/src/webhooks.rs:320-327, docs/api/webhooks.md:47, docs/api/webhooks.md:99
- **Cost:** each typing/online/paused change is sealed, fsynced (`synchronous=FULL`) and enqueued in the same `(session, chat)` lane as messages. During a Wavely outage every typing toggle queues; on recovery the chat drains one event at a time at 10 per second per session, so stale `typing` events are delivered before the real messages queued after them, and each one carries a fresh `sentAt` so Wavely's freshness check accepts it. A presence event Wavely refuses with 5xx holds the chat's messages behind it for up to 24 h, then lands in dead letters and trips `FastwaDeadLetters`.
- **Fix:** give presence its own path: a short TTL (drop if older than ~30 s at delivery, mark delivered) or a separate lane key so it never blocks messages; optionally skip the outbox entirely and post best-effort.
- **Guard:** a delivery test where a presence event and a later message share a chat and the receiver answers 503 then 200, asserting the message is not held behind the presence event and a stale presence is dropped.
- **Settle:** check whether Wavely's `presence.update` intake discards events by `timestamp` age; if it does, the cost is the lane blocking and fsync only.

### E-04 — `message.ack` event ids include the time FastWA saw the receipt, so repeated receipts are not deduped

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `E3:crates/fastwa-core/src/events.rs:ack_events`
- **Evidence:** crates/fastwa-core/src/events.rs:198-205, crates/fastwa-whatsapp/src/events.rs:143-150, crates/fastwa-whatsapp/src/events.rs:179-191
- **Cost:** the key digests `now`, so a receipt WhatsApp sends again after a reconnect, and the `ServerAck` plus `Receipt::Sent` pair that both map to `SERVER`, each get a distinct `evt_` id and a webhook. `UNIQUE (session, event_id)` cannot dedupe them and neither can Wavely by id. Wavely's ack apply is forward-only, so the cost is extra webhooks and writes, not corrupt state.
- **Fix:** key acks on `(session, chat, id, level)` without `now`.
- **Guard:** an envelope test asserting two acks with the same id and level produce one outbox row.

## Noted, lower value

- A chat whose head event retries for 24 h dead-letters every later event of that chat without one attempt once the head goes, because the window runs from each row's own `enqueued_at` — crates/fastwa-server/src/webhooks.rs:298-302; documented separately in docs/api/webhooks.md:95 and :99, the combined effect is not.

- Replayed dead letters keep their old `seq` and reach Wavely after newer events of the same chat already delivered (e.g. an edit after a later revoke) — crates/fastwa-store/src/dead.rs:93-98.

- One `tokio::spawn(download_then_release)` per inbound media message, no pool — crates/fastwa-whatsapp/src/inbound.rs:162-177 (Scalability).

- `compact` runs inline in the delivery loop; a large delete stalls polling — crates/fastwa-server/src/webhooks.rs:186-192 (Performance).

- `transition` writes status, me and reason as three separate store calls — crates/fastwa-core/src/sessions.rs:339-341 (Reliability).

- Per-session token buckets are never pruned — crates/fastwa-server/src/webhooks.rs:259-264 (bounded by session count).

## Probed and clean

- E1 inbound messages, edits, revokes, reactions — committed to the outbox inside the library's durability hook before the receipt (crates/fastwa-whatsapp/src/inbound.rs:118-184, crates/fastwa-whatsapp/src/protocol.rs:222-240).

- E2 outbox cleanup — delivered rows have body wiped (outbox.rs:327) and are compacted after 7 days or past the 1 GB cap (outbox.rs:383-412, core webhooks.rs:18-19).

- E3 message/edit/revoke/reaction keys are deterministic over message id and content; `INSERT OR IGNORE` on `UNIQUE (session, event_id)` (events.rs:166, 228-235, 260-266, 286-294; outbox.rs:106-119).

- E3 in-flight double send — `in_flight` map filters rows a poll reads while their delivery runs; covered by tests/webhooks/delivery.rs:344.

- E6 shapes — every sent event type has a fixture in tests/compat/fixtures/webhooks/ replayed by tests/compat/webhooks.rs.

- E7 `PendingOutbox` — rebuilt from one query at start (outbox.rs:34-43); add/remove kept in step in commit, delivered, dead_letter, replay.

- E10 sweeps — single-loop interval tasks with cutoff-based deletes catch up after downtime and cannot overlap (audit.rs:68-77, sending.rs:192-199, main.rs:121-132); held rows released at start (main.rs:101-108).

- E11 `recent_messages` — second commit after the outbox, both idempotent, tracked (open-work.md:61-63).

## Not applicable

- E5 — no client subscriptions, sockets or channels; outbound is one webhook URL per session.

- E8 — no read model served to clients; API reads live state. Metrics gauges come from the in-memory map with no age field needed.

- E9 — FastWA receives no HTTP webhooks; it is the sender.
