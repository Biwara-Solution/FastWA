# Operability — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed logs, metrics, alerts, audit, health and the runbooks. The sender that carries every inbound message and the send path have no series of their own, the audit trail omits key lifecycle, and health checks nothing. Several promises in the design (session names in logs, a version-refusal alert, a restore that works) are filed under Records.

## Findings

### O-01 — Creating, rotating and revoking API keys writes no audit row

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `O3:crates/fastwa-server/src/keys.rs:create`
- **Evidence:** crates/fastwa-server/src/keys.rs:76-110, crates/fastwa-server/src/keys.rs:134-148, crates/fastwa-server/src/keys.rs:150-180, crates/fastwa-server/src/keys.rs:182-198, docs/api/audit.md:3, crates/fastwa-server/src/backup.rs:25
- **Cost:** audit rows exist only for backup, export/confirm/rollback/import and dead-letter replay. Minting a scoped key, which can carry `backup:export` or `messages:send`, leaves no trace. So do revoking one, rotating the worker admin key online and rotating a session's webhook HMAC key. `docs/api/audit.md:3` says FastWA audits "each operator action that hands out keys", and key creation is exactly that. After a leak, nobody can tell who minted the key that exported a backup. `docs/api/audit.md:3` says FastWA writes one audit row for 'each operator action that hands out keys or moves data' and then lists backup export, session moves and dead-letter replay; no record chooses to leave key minting, rotation and revocation out. Access listed it as noted.
- **Fix:** call `state.store.audit(&caller.id, "key.create" | "key.revoke" | "key.rotate" | "webhook_key.rotate", subject)` in each handler, with the new key id or the session name as the subject. Add `Extension<ApiKeyInfo>` to the handlers that lack it.
- **Guard:** a test in `tests/keys/` that creates, rotates and revokes a key and asserts three rows in `GET /api/v2/audit`.
- **Also seen by:** access.

### O-02 — The metrics page drops a series when its query fails, and nothing alerts on a missing series or a down target

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `O8:crates/fastwa-server/src/metrics.rs:scrape`
- **Evidence:** crates/fastwa-server/src/metrics.rs:123-145, deploy/alerts.yml:23-28, deploy/alerts.yml:54-61
- **Cost:** if `dead_letter_count` or `last_backup_at` fails (the read pool is exhausted, or the store errors), the page leaves the gauge out. `fastwa_webhook_dead_letters > 0` and `FastwaBackupStale` then have no data and resolve, so the failure looks healthy. No rule covers `up == 0` or `absent(fastwa_sealed)`, so a crashed or unreachable worker is not paged by this file. The failure is silent until someone opens Grafana.
- **Fix:** emit `fastwa_scrape_errors_total{series}` and keep the last good value. Add `FastwaDown: up{job="fastwa"} == 0 for 2m` and `absent(fastwa_webhook_dead_letters)` / `absent(fastwa_last_backup_timestamp_seconds)` rules.
- **Guard:** a promtool rule test (`promtool test rules`) over `deploy/alerts.yml` with a missing-series case, run beside the docs parity test.

### O-03 — `/healthz` checks nothing, so a dead writer thread or a dead sender keeps the container healthy

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `O4:crates/fastwa-server/src/shell.rs:healthz`
- **Evidence:** crates/fastwa-server/src/shell.rs:31-33, crates/fastwa-server/src/healthcheck.rs:249-266, crates/fastwa-store/src/writer.rs:25-38, crates/fastwa-store/src/writer.rs:88-103, crates/fastwa-server/src/main.rs:118, crates/fastwa-server/src/main.rs:187-203
- **Cost:** the Docker `HEALTHCHECK` calls `/healthz`, which always answers `{"status":"ok"}`. The store's single writer is one OS thread. If it panics, every write returns `WriterStopped` for good: no inbound ack, no send ledger, no session state. The process stays healthy, so Swarm never restarts it. The same holds for the webhook sender task and the 5-second capacity watcher, whose `JoinHandle`s are never polled. A panicking spawned task ends silently. Detection relies on `FastwaOutboxStalled` (about 6 minutes, and only for the sender) or on Wavely's users.
- **Fix:** keep liveness cheap but real. `/healthz` answers `503` when the writer thread `is_finished()` or when the sender's or watcher's handle is finished. Expose `Writer::commits` as `fastwa_store_commits_total`, so a stalled writer shows as a flat counter.
- **Guard:** a test that drops the writer's channel, or aborts the sender handle, and asserts `/healthz` answers `503`.
- **Settle:** check whether any path in a writer job closure or in `WebhookSender::launch` (the `lanes[lane]` index) can panic under real input.

### O-04 — The webhook sender has no counter and no log, and drops every store error and transport failure

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `O1:crates/fastwa-server/src/webhooks.rs:WebhookSender::deliver`
- **Evidence:** crates/fastwa-server/src/webhooks.rs:99-113, crates/fastwa-server/src/webhooks.rs:186-196, crates/fastwa-server/src/webhooks.rs:297-330, crates/fastwa-server/src/webhooks.rs:332-361, crates/fastwa-server/src/metrics.rs:81-151, docs/operations.md:42-54, crates/fastwa-store/src/outbox.rs:341-351
- **Cost:** the webhook is the path that carries every inbound message to Wavely. There is no attempt or outcome counter, no status-code breakdown and no latency series. The file writes no log line at all. `post` turns a DNS refusal by `CheckedResolver`, a TLS error, a timeout and a body that does not parse (`serde_json::from_str(...).ok()?`, line 333) into the same `None`, which counts as `Retry`. `compact`, `due`, `delivered`, `retry_at` and `dead_letter` errors are discarded with `let _ =` or `Err(_) => 0`. If the store refuses `due` on every poll, the sender spins every 200 ms and logs nothing. During an incident the operator has `FastwaOutboxStalled` after about 6 minutes and nothing to tell a receiver that answers `500` apart from an allowlist that drops every address or a corrupt row. Reliability and Events found the behaviour behind the silence: when `retry_at` fails after a failed post, `due_at` stays in the past and the next poll (about 200 ms later) resends, so the `retry_delay` backoff is skipped and only the per-session bucket (10 a second) limits the rate against a receiver that is already failing; when `delivered` fails after a `2xx` the row is sent again and `attempts` does not grow, so the 4xx and 5xx window logic runs on a count that is too low. The two rare triggers need a store error, which is why the severity is medium; the missing series and log lines are what make any of it visible.
- **Fix:** add `fastwa_webhook_attempts_total{outcome="delivered|retry|dead_letter"}`, `fastwa_webhook_failures_total{kind="status_4xx|status_5xx|status_429|timeout|connect|resolve_refused|bad_body"}` and a `fastwa_webhook_duration_seconds` histogram. Return a small error enum from `post` in place of `Option<u16>`. Log `warn` once per state change (not per attempt) with the session name, event id, attempt number and failure kind. Log every swallowed store error at `warn`. After a failed `retry_at`, keep the row in `in_flight` with an in-memory `not_before`, so the backoff still applies, and count the errors in `fastwa_webhook_store_errors_total`.
- **Guard:** a test in `tests/webhooks/` that answers `500`, then refuses the connection, then answers `410`, and asserts each failure kind moves its counter on `/metrics`. A delivery test with a fake store whose `retry_at` fails, asserting the row is not posted again before `retry_delay(1, 0)`.
- **Also seen by:** reliability, events.

### O-05 — Outbound WhatsApp sends have no counter, no objective and no alert

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `O11:deploy/alerts.yml:send-path`
- **Evidence:** crates/fastwa-core/src/messages.rs:152-185, deploy/alerts.yml:1-69, docs/operations.md:42-67, crates/fastwa-server/src/metrics.rs:81-151
- **Cost:** a send from Wavely is the main user flow. No series counts sends, WhatsApp refusals (`NotConnected`, refusal codes), `unknown` outcomes or send latency. All eight alerts measure the inbound outbox, resources, sealing, backups or clock. A worker whose sessions show `WORKING` while every send fails or hangs pages nobody. Wavely's users see it first. No availability or latency objective is written for sending, inbound delivery or pairing. Only `FastwaDeadLetters` points to a runbook. Wavely owns the user-facing objective and sees its own send outcomes, which is why the severity is medium; FastWA still has no series of its own to tell a refusing WhatsApp from a failing worker.
- **Fix:** count `fastwa_sends_total{kind="text|media",outcome="sent|refused|not_connected|unknown"}` and add a `fastwa_send_duration_seconds` histogram at `Messages::send`. In `docs/operations.md`, state a send-success objective and an inbound freshness objective (the outbox one exists in effect). Add a burn-rate alert on send failures. Put a `runbook` annotation on every rule.
- **Guard:** a test that refuses a send through the fake `Protocol` and asserts `fastwa_sends_total{outcome="refused"}` moves. A check in `tests/server/docs_parity.rs` that every rule in `deploy/alerts.yml` carries a `runbook` annotation that resolves to a heading in `docs/operations.md`.

### O-06 — Audit rows are written in a separate commit after the action they record

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `O3:crates/fastwa-server/src/moves.rs:confirm`
- **Evidence:** crates/fastwa-server/src/moves.rs:104-111, crates/fastwa-server/src/moves.rs:80-86, crates/fastwa-server/src/moves.rs:166-170, crates/fastwa-server/src/dead_letters.rs:81-85, crates/fastwa-store/src/backup.rs:115-124
- **Cost:** `confirm` clears the Signal state, deletes the session and releases the hold, and only then writes `session.export.confirm` as its own write job. A crash or a writer error between the two leaves a deleted session with no audit row. The route also answers `500` after the deletion has committed. Replay and import have the same order.
- **Fix:** take the audit insert as a closure argument to the store methods that mutate (`export_session`, `import_session`, `replay_dead_letters`, the confirm sequence). Run the insert in the same `write` job, so the row and the change commit together.
- **Guard:** a store test that makes the audit insert fail (a `CHECK` on an empty action) and asserts the mutation rolled back.

## Noted, lower value

- `WAHA_BASE_URL` defaults to `http://localhost:3000` and is not parsed as a URL, so a worker started without it hands Wavely media links that fail at the first inbound photo — crates/fastwa-server/src/config.rs:28, crates/fastwa-server/src/config.rs:329-334 (O6).

- `Files::sweep` drops a store error without a log, so received media (personal data, with its key in the row) outlives `WHATSAPP_FILES_LIFETIME` with no signal — crates/fastwa-server/src/files.rs:96-103 (O8/O9).

- MCP tool calls are logged without a request id and send no `X-Request-Id` to the worker, although design.md:288 says "logged with its request id", so an MCP action cannot be joined to the worker's lines — crates/fastwa-mcp/src/rpc.rs:113-119 (O2, drift).

- `DELETE /api/sessions/{name}` and `logout` destroy a number's Signal keys with no audit row — crates/fastwa-server/src/sessions.rs:106-111 (O3).

- `Writer::commits` exists but is not exported, and there is no `fastwa_build_info{version}`, so a deploy or a stalled writer cannot be seen in Prometheus — crates/fastwa-store/src/writer.rs:40-42, crates/fastwa-server/src/metrics.rs:81-104 (O1).

- No counters for inbound media downloads (timeouts that deliver `media: null`) or ffmpeg conversions (`422` on a sandbox kill) — crates/fastwa-server/src/convert.rs:124-127, crates/fastwa-server/src/main.rs:168-175 (O1).

## Probed and clean

- O6 — `Config::from_lookup` parses every setting at start, and `ConfigError` names the variable and never the value. A bad master key fails at boot (crates/fastwa-server/src/config.rs:263-281, :285-378; main.rs:54-61).

- O7 — dead-letter replay is idempotent (docs/api/webhooks.md:137). Held media events are released at start and swept every minute (main.rs:96-132). Pending sends are settled at start (main.rs:184-186). `fastwa restore` checks integrity and version and moves the old store aside (crates/fastwa-store/src/backup.rs:84-113).

- O5 (mechanics) — the backup uses SQLite's online backup, is staged and then cleaned at start, is audited, and has a staleness alert (docs/operations.md:15-21, deploy/alerts.yml:54-61, crates/fastwa-server/src/metrics.rs:136-142).

- O10 (migrations) — they are forward-only, a store newer than the build is refused (db.rs:62-70), and the two row-dropping migrations are documented (operations.md:131-136). Wavely's stack runs the workers stop-first, so two processes never open one volume.

- O4 (readiness) — `/readyz` separates sealed, draining and full from liveness (crates/fastwa-server/src/shell.rs:35-54).

## Not applicable

- O11 error budgets per tenant — single-consumer worker, and Wavely owns the user-facing objective. The send and freshness objectives are still filed as O-05.
