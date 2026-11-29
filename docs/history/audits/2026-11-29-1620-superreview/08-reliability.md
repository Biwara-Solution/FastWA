# Reliability and concurrency — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed retries, idempotency, atomicity, deadlines, shutdown and concurrency. Inbound durability and the send reservation are well built. The defects are at the edges of them: one undecodable outbox row stops every webhook, a send WhatsApp accepted can be answered as an error, inbound media downloads have no ceiling, and session transitions run under one global lock in four separate writes.

## Findings

### R-01 — One undecodable outbox row stops webhook delivery for every session

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** defect · **Status:** new
- **Fingerprint:** `R1:crates/fastwa-store/src/outbox.rs:Outbox::due`
- **Evidence:** crates/fastwa-store/src/outbox.rs:286-294, crates/fastwa-store/src/outbox.rs:316-319, crates/fastwa-store/src/outbox.rs:193-197, crates/fastwa-server/src/webhooks.rs:193-196
- **Cost:** `due` decodes every selected row and collects into one `Result`, so a single row whose sealed body fails to open (`Tampered`), is not UTF-8, or names an invalid session fails the whole call. `run` maps that `Err` to `0` launched and polls again in 200 ms. The bad row is the head of its chat, so the query selects it on every poll. Delivery stops for all sessions on the worker, up to 150 per worker in Wavely's sizing, until someone edits the sealed SQLite file by hand. No route can move the row to `dead_letters`. Nothing logs the error. The only signal is `FastwaOutboxStalled` after 5 minutes (deploy/alerts.yml:15-16), and it does not name the cause. The trigger is rare: one row whose sealed body fails to open, is not UTF-8, or names a session a later build rejects. The blast radius is the whole worker and nothing logs it (O-04).
- **Fix:** decode each row on its own in `due`. Return the good rows, and send the seq of each bad row to `dead_letter`, or to a quarantine flag, together with a `tracing::error!` that carries only the seq and a `fastwa_outbox_undecodable_total` counter. In `run`, log the `Err` arm instead of dropping it.
- **Guard:** a store test that writes one row with a corrupted `body`, then asserts that `due` still returns the other sessions' rows and that the bad row has moved to `dead_letters`.
- **Also seen by:** events.

### R-02 — A send that WhatsApp accepted is answered as an error, and its key stays `pending`, when the ledger write after it fails

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** defect · **Status:** new
- **Fingerprint:** `R1:crates/fastwa-core/src/messages.rs:Messages::send`
- **Evidence:** crates/fastwa-core/src/messages.rs:178-187, crates/fastwa-store/src/sends.rs:108-121, crates/fastwa-core/src/messages.rs:238-256, crates/fastwa-server/src/main.rs:184
- **Cost:** `self.ledger.finish(...).await?` comes before `outcome?`. If the store refuses the write (a full disk, or a failed writer commit), the message has already reached WhatsApp but the caller gets an error. The row stays `pending`, so every retry with the same `Idempotency-Key` gets `MessageError::Pending`. `recover` settles it only at the next process start. Wavely then shows a delivered message as failed, or an operator sends it again without the key and the contact receives it twice.
- **Fix:** when `dispatch` succeeded, retry `finish` a few times with backoff and then return `Ok(Sent)` while logging the ledger failure. Or run `recover` for stale `pending` rows on the hourly `maintain` tick as well as at boot.
- **Guard:** a messages test with a fake `Idempotency` whose `finish` fails once, asserting that `send_text` returns `Ok` and that a later `status` reads `sent`.

### R-03 — Each inbound media message spawns its own download task, with no ceiling

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `R7:crates/fastwa-whatsapp/src/inbound.rs:download_then_release`
- **Evidence:** crates/fastwa-whatsapp/src/inbound.rs:162-178, crates/fastwa-whatsapp/src/inbound.rs:68-73, crates/fastwa-server/src/files.rs:132-153, crates/fastwa-server/src/spool.rs:205-218, crates/fastwa-server/src/spool.rs:46-62
- **Cost:** any WhatsApp contact controls how many downloads run, because each media message they send becomes one `tokio::spawn`. Only `media_download_timeout` and the spool byte quota bound them. All downloads on the worker append through one `std::sync::Mutex` in `FileSpool`, and that lock is held across AES-GCM sealing and `write_all`. A burst of media across 150 sessions therefore queues runtime threads on one lock inside a 384 MB container. The library's per-download buffers are outside the 64 MB budget (docs/open-work.md, memory budget item). Outbound media already has a semaphore (crates/fastwa-server/src/media.rs:70-82); inbound media has none. System design adds that the held outbox rows block each chat's later webhooks until the download ends, and that after a restart or reconnect this is exactly the offline flood the design says it controls (`docs/design.md:251`).
- **Fix:** put a `Semaphore` (for example 8) in `Inbound`, and acquire it inside `download_then_release` before the timed download starts. The held outbox rows already carry the events that wait, so a queued download loses nothing.
- **Guard:** an inbound test that commits 50 media messages through a fake downloader that counts concurrent calls, asserting a peak of 8 or fewer.
- **Also seen by:** system design.

### R-04 — Reconnect backoff resets on every `Connected`

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `R3:crates/fastwa-core/src/sessions.rs:Sessions::run`
- **Evidence:** crates/fastwa-core/src/sessions.rs:255-259, crates/fastwa-core/src/sessions.rs:265, crates/fastwa-core/src/sessions.rs:280-286, crates/fastwa-core/src/sessions.rs:98-108, crates/fastwa-whatsapp/src/events.rs:201
- **Cost:** `attempt = 0` runs on every `Connected`, so a connection that drops right after it connects always backs off for at most 2 s with full jitter. `StreamReplaced` maps to a retryable `Disconnected`. If the same device credentials run in two places (a rollback with `confirmNotImported: true` after a real import, or a restored snapshot), the two workers keep replacing each other with no end. Each cycle writes three store rows and queues two `session.status` webhooks to Wavely. Constant reconnects of one linked device are the kind of traffic that gets a number flagged.
- **Fix:** reset `attempt` only after the connection has stayed up for a minimum time (for example 60 s). Treat `StreamReplaced` as terminal, like `LoggedOut`: settle `FAILED` with reason `stream_replaced` and do not retry.
- **Guard:** a `Sessions::run` test with a fake protocol that emits `Connected` then `Disconnected` in a loop, asserting that the sleep durations grow past 2 s.
- **Settle:** whether whatsapp-rust 0.7.0 itself stops reconnecting after `StreamReplaced`. If it does not, the ping-pong happens.

### R-05 — Calls into whatsapp-rust on the request path carry no deadline of FastWA's

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `R2:crates/fastwa-whatsapp/src/protocol.rs:WhatsappProtocol::send_text`
- **Evidence:** crates/fastwa-whatsapp/src/protocol.rs:289-305, crates/fastwa-whatsapp/src/protocol.rs:307-341, crates/fastwa-whatsapp/src/protocol.rs:355-382, crates/fastwa-server/src/sending.rs:115-140
- **Cost:** no `tokio::time::timeout` wraps these calls, and no `TimeoutLayer` exists. A grep of `crates/fastwa-server/src` for timeout finds only the webhook, convert, multipart, healthcheck and supervisor timeouts. If the library waits on a stalled socket or a media upload, the HTTP request hangs until Wavely's client gives up, and the idempotency row stays `pending` while it hangs. A retry then answers `Pending` instead of a result.
- **Fix:** wrap each `Protocol` call in `Messages`, or each adapter method, in `tokio::time::timeout` (for example 30 s for text and the configured upload limit for media). Map the elapsed case to `ProtocolError::Failed`, which records `unknown`.
- **Guard:** a test with a fake `Protocol` whose `send_text` never resolves, asserting that the route answers within the deadline and that the key reads `unknown`.
- **Settle:** read whatsapp-rust 0.7.0 `send_message_with_options` and `upload_stream` for internal IQ and HTTP timeouts. The crate is not in a local registry on this host.

### R-06 — Shutdown stops sessions one after another within a single 10-second window

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `R12:crates/fastwa-server/src/sessions.rs:stop_all`
- **Evidence:** crates/fastwa-server/src/sessions.rs:311-321, crates/fastwa-server/src/main.rs:223-228, crates/fastwa-server/src/config.rs:17-18
- **Cost:** for each running session, `stop_all` aborts the loop, waits on it (up to 5 s), then awaits `protocol.stop` (`handle.shutdown()`), all in sequence. The whole loop is cut off after 10 s. With about 150 sessions per worker, any per-session shutdown above about 65 ms leaves the remaining sessions without a library shutdown before the process exits. Whatever the library flushes on shutdown, such as its signal write-behind (docs/open-work.md memory-budget item), is lost for those sessions. The Swarm grace is 45 s against 30 s of drain plus 10 s of stop (Wavely deploy/wavely-stack.yml:342), so there is little room to raise the window instead. Scalability found the same loop: at 300 sessions the 10 s window allows 33 ms each.
- **Fix:** stop sessions concurrently through a `JoinSet` bounded to about 16, under the same `SESSION_CLOSE`.
- **Guard:** a server test with 50 fake sessions whose `stop` takes 100 ms, asserting that every one is stopped before `stop_all` returns.
- **Settle:** time `stop_all` with 150 sessions in the soak drill, or read whatsapp-rust 0.7.0 `BotHandle::shutdown` to see what it flushes.
- **Also seen by:** scalability.

### R-07 — Every session state change runs under one global lock, across four separate writer round trips that are not atomic

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `R9:crates/fastwa-core/src/sessions.rs:Sessions::transition`
- **Evidence:** crates/fastwa-core/src/sessions.rs:122, crates/fastwa-core/src/sessions.rs:333-361, crates/fastwa-core/src/sessions.rs:363-369, crates/fastwa-store/src/writer.rs:12, crates/fastwa-store/src/writer.rs:88-103
- **Cost:** `turns` is one `AsyncMutex<()>` for all sessions. Under it, `set_status`, `set_me`, `set_reason` and the status outbox commit are four `write` calls. A lone write waits up to the writer's 5 ms batch window, so each transition costs about 20 ms or more and runs serially across the worker. When 150 sessions resume or flap, the transitions queue for seconds. A slow disk blocks `stop`, `start` and `logout` on every session. A crash between the writes leaves `status`, `me` and `reason` disagreeing in the store. A failed status-event commit is dropped by `let _` with no log line. Performance measured the same lock: a mass reconnect (a restart, `resume` starting every session, a network blip) queues 300 sessions x 2-3 transitions serially for 12-18 s and 2,400-3,600 fsyncs, and each session's event loop waits in `settle` for that time (`docs/open-work.md:117` tracks the start-all-at-once, not this lock).
- **Complexity:** O(s * t * 4) serial commits, s = sessions <= 300, t = transitions per reconnect (2-3) → O(s * t) single commits that group commit can overlap
- **Fix:** add one store method that writes status, me and reason and inserts the status outbox row in a single `write` (`commit` already accepts ops plus events). Replace the global `turns` with a per-session lock. Log a failed event commit.
- **Guard:** a core test that runs transitions for two sessions concurrently with a fake store that blocks one, asserting that the other completes.
- **Also seen by:** performance.

### R-08 — A session config update writes the event filter and the webhook target in two steps

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `R10:crates/fastwa-server/src/sessions.rs:update`
- **Evidence:** crates/fastwa-server/src/sessions.rs:395-401, crates/fastwa-server/src/sessions.rs:340-348
- **Cost:** `set_config` and `set_session_network` are separate writes. If the second fails, the session keeps its new `events` filter and metadata with its old URL and HMAC key, and the route answers 500. `create` compensates with a delete, but `update` has no compensation.
- **Fix:** write both in one store method (one `write` closure).
- **Guard:** a test with a store that fails `set_session_network`, asserting that the stored config is unchanged.

## Noted, lower value

- R10 export confirm clears the signal state, deletes the session and releases the hold in three writes. A failure after the delete leaves the `meta` hold row orphaned, and a second confirm answers 404. crates/fastwa-server/src/moves.rs:104-107

- R6 `Idempotency::finish` updates the row with no `state = 'pending'` predicate and ignores the row count. Only the reservation owner calls it, and `recover` runs before the listener serves (main.rs:184 before main.rs:210), so no race exists today. crates/fastwa-store/src/sends.rs:111-117

- R6 `retry_at` has no `delivered_at IS NULL` predicate. Harmless, because `due` filters on `delivered_at`. crates/fastwa-store/src/outbox.rs:344

- R13 the webhook retry window and dead-letter cutoff are wall-clock differences. A backward NTP step or VM resume can dead-letter early. Only the clock-drift alert notices. crates/fastwa-server/src/webhooks.rs:298-299, crates/fastwa-server/src/webhooks.rs:321-324

- R8 `FileSpool` holds one `std::sync::Mutex` across encryption and `File::write_all`, which can run on runtime threads through `SpoolWriter::write`. Cost depends on whether the library writes from a blocking thread. crates/fastwa-server/src/spool.rs:205-218, crates/fastwa-whatsapp/src/media.rs:161-168

- R1 `Writer::commit` returns without completing the batch when `conn.transaction()` fails, so callers see `WriterStopped` instead of the real error. crates/fastwa-store/src/writer.rs:105-108

- R1 `Messages::remember_sent` drops a store error from the recent-ids write, so `sendSeen` with no ids may miss a message. crates/fastwa-core/src/messages.rs:202

## Probed and clean

- R4 inbound WhatsApp messages: the pending-inbound delete and the outbox insert commit in one write, with `INSERT OR IGNORE` on `event_id`, so a redelivery inserts nothing and spawns no second download (`inserted.contains`). crates/fastwa-store/src/outbox.rs:98-125, crates/fastwa-whatsapp/src/inbound.rs:158-177

- R4 sends with `Idempotency-Key`: `INSERT OR IGNORE` reservation, and an existing row is replayed. crates/fastwa-store/src/sends.rs:82-104, crates/fastwa-core/src/messages.rs:178-182

- R5 signal-state ops and outbox events share one savepoint (`write_keys`). Each `write` is a savepoint inside the batch transaction, and an `Err` rolls it back. crates/fastwa-store/src/outbox.rs:98-101, crates/fastwa-store/src/writer.rs:78-86

- R6 `delivered` (`delivered_at IS NULL ... RETURNING`), `release` (`due_at = HELD`) and `release_held` name the state they leave. Session status changes are serialised by `turns` in a single-process store. crates/fastwa-store/src/outbox.rs:269-271, crates/fastwa-store/src/outbox.rs:327-328, crates/fastwa-store/src/outbox.rs:184-186

- R7 webhook deliveries: a `Semaphore(MAX_IN_FLIGHT)` permit is taken before each spawn. Outbound media uses a running-plus-queued semaphore, and video conversion a `turn` mutex. crates/fastwa-server/src/webhooks.rs:234-249, crates/fastwa-server/src/media.rs:70-82, crates/fastwa-server/src/convert.rs:242

- R8 `in_flight`, `buckets`, the auth verified cache and peer failures sit behind mutexes, with poison recovery. The `retain` and `due` interleaving in the sender cannot launch a row twice. crates/fastwa-server/src/webhooks.rs:184, crates/fastwa-server/src/webhooks.rs:212-216, crates/fastwa-server/src/auth.rs:85-99

- R2 webhook POST: ureq `timeout_global` 10 s, no redirects, no proxy. MCP client: `timeout_global` 60 s. ffmpeg: `timeout` plus `kill_on_drop`. Multipart stall limit. crates/fastwa-server/src/webhooks.rs:135-140, crates/fastwa-mcp/src/api.rs:43-47, crates/fastwa-server/src/convert.rs:251-263, crates/fastwa-server/src/multipart.rs:59

- R3 webhook retries use `retry_delay` with jitter and a window cap. Session restarts use capped exponential backoff with full jitter (apart from the reset finding). Release of held rows: 4 attempts with doubling. crates/fastwa-server/src/webhooks.rs:320-327, crates/fastwa-whatsapp/src/inbound.rs:77-96

- R10 inbound media: a timed-out or dropped download releases its held rows through `ReleaseOnDrop`, and the spool file through `Unfinished`. A 60 s sweep releases stale held rows. crates/fastwa-whatsapp/src/inbound.rs:99-116, crates/fastwa-server/src/files.rs:35-47, crates/fastwa-server/src/main.rs:121-132

- R11 a media download failure delivers the event without `media` instead of failing it. A webhook target lookup error is retried after 5 s. crates/fastwa-server/src/files.rs:149-153, crates/fastwa-server/src/webhooks.rs:303-309

- R12 SIGTERM is handled, `/readyz` drains, the HTTP drain is 30 s, session loops are aborted then stopped, and delivery runs until after the sessions stop. Grace 45 s covers 30 s plus 10 s. crates/fastwa-server/src/serve.rs:10-58, crates/fastwa-server/src/main.rs:210-229

- R13 core logic reads time through the `Clock` port. `Instant` is used only for in-process rate limits and timings. `keys::now_secs` stamps key expiry at the edge. crates/fastwa-core/src/sessions.rs:271, crates/fastwa-server/src/auth.rs:136, crates/fastwa-store/src/keys.rs:58-64

## Not applicable

- R9 leases: no distributed lease or lock exists. Each worker owns its SQLite file, and the move hold is a row checked under the per-session lock. The global `turns` lock is filed as R-07.
