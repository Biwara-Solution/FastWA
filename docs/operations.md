# Operations

What an operator does with a running worker: backups, metrics and alerts, incident runbooks, and the soak results that size a worker.

| Incident | Runbook |
| --- | --- |
| `/readyz` answers `503` and the worker is sealed | [Worker will not unseal](#worker-will-not-unseal) |
| Many sessions left `WORKING` at once | [Bulk logouts](#bulk-logouts) |
| Webhook events pile up | [Outbox growing](#outbox-growing) |
| The data volume is nearly full | [Disk full](#disk-full) |
| The volume is lost or the store is corrupt | [Restore from a backup](#restore-from-a-backup) |

Each runbook starts from an alert or a metric in [Metrics and alerts](#metrics-and-alerts). Commands use `$WORKER` for the worker's address and `$ADMIN_KEY` for the value of `FASTWA_API_KEY`.

## Backups

`GET /api/v1/backup` streams a snapshot of the store made with SQLite's online backup, so the worker keeps serving while it runs. It needs the admin key or a key with the scope `backup:export`, and every call writes an audit row in the `audit` table. See [api/keys.md](api/keys.md#get-apiv1backup).

The snapshot holds the same encrypted columns as the live store: Signal keys, outbox bodies, HMAC keys and proxy credentials are sealed under the data key, and the data key is wrapped by `FASTWA_MASTER_KEY`. Anything that holds a snapshot and the master key holds every session's keys, so store snapshots where only the backup job can read them. Names, webhook URLs and session config are not sealed.

The snapshot is staged as `fastwa.db.snapshot-<hex>` next to the database, streamed, and deleted as soon as it is open. A crash mid-request can leave one behind; the worker deletes any such file when it starts.

## Restore from a backup

This runbook is unproven for sending: no restored session has yet sent a message a phone shows (the restore drill in [drills.md](drills.md) checks it), and a restore rolls the Signal send counters back, so an hour-old snapshot can make a restored session reuse message keys its peers have consumed. Receiving after a restore probably works; sending is the part to watch.

```
docker run --rm -v <volume>:/data -v <snapshot dir>:/in:ro \
  -e FASTWA_API_KEY=<admin key> ghcr.io/biwara-solution/fastwa:<tag> restore /in/<snapshot>
```

`fastwa restore <file>` reads the same environment as the worker, because it takes the data directory from `FASTWA_DATA_DIR`. It does three things in order:

1. Checks the snapshot: it must pass `PRAGMA integrity_check`, carry a FastWA schema version, and not be newer than the version this build supports.
2. Copies it to a staging file, so a failed restore leaves no half-written store and keeps the old one.
3. Moves an existing `fastwa.db` aside as `fastwa.db.before-restore-<unix seconds>`, with its `-wal` and `-shm` files, logs where it went, and renames the staging file to `fastwa.db`. Delete the old copy once the restored worker is healthy.

Then start the worker with the master key that sealed the snapshot. A different master key fails at unseal with `403` and changes nothing. Sessions that were `WORKING` at snapshot time resume on their own. A message that arrived after the snapshot and no longer decrypts is recovered through WhatsApp's retry receipts.

After every restore, before Wavely sends real traffic, send one probe message from each restored session to a phone you hold and check that it arrives and reads normally. If a probe fails to decrypt, stop sending from that session and pair it again with `POST /api/v1/sessions/{name}/logout` followed by `start`. The monthly restore drill in [drills.md](drills.md#restore-drill) does the same on a canary.

## Metrics and alerts

`GET /metrics` answers in the Prometheus text format on port 9090, a separate listener from the API (`FASTWA_METRICS_BIND`). It needs no key, answers while the worker is sealed, and never carries a session name, chat id, phone number or key. The labels are `status`, `reason`, `kind`, `outcome`, `series` and `le`, and each takes its values from a fixed list.

| Series | Meaning |
| --- | --- |
| `fastwa_sessions{status}` | Sessions by status, with every status present. |
| `fastwa_sessions_failed{reason}` | Sessions now `FAILED`, by reason. |
| `fastwa_session_failures_total{reason}` | Times a session moved to `FAILED` since the process started, by reason. |
| `fastwa_sends_total{kind,outcome}` | Sends settled, by kind (`text`, `media`, or `content` for a location, a contact card, a link preview or a reply) and outcome. |
| `fastwa_send_duration_seconds` | Histogram of the time a send took. |
| `fastwa_scrape_errors_total{series}` | Times a series could not be read and the page showed the last good value: `dead_letters`, `last_backup`, `resources` or `sessions`. |
| `fastwa_sealed` | 1 while the store waits for the master key. |
| `fastwa_accepting` | 1 while the worker takes new sessions. |
| `fastwa_outbox_pending` | Events waiting for delivery. |
| `fastwa_outbox_oldest_pending_seconds` | Age of the oldest of them, 0 when none waits. |
| `fastwa_webhook_dead_letters` | Dead-lettered events that nobody has replayed. |
| `fastwa_webhook_dead_total` | Events moved to dead letters since the process started. |
| `fastwa_webhook_attempts_total{outcome}` | Deliveries settled: `delivered`, `retry` or `dead_letter`. |
| `fastwa_webhook_failures_total{kind}` | Failed attempts by `status_4xx`, `status_5xx`, `status_429`, `timeout`, `connect`, `resolve_refused` and `bad_body`. |
| `fastwa_webhook_duration_seconds` | Histogram of the time a webhook request took. |
| `fastwa_webhook_store_errors_total` | Outbox updates the sender could not write. The row waits out its backoff in memory. |
| `fastwa_webhook_presence_dropped_total` | Presence events dropped for being older than 30 seconds at delivery. |
| `fastwa_store_commits_total` | Group commits of the store writer; a flat counter on a busy worker means a stalled writer. |
| `fastwa_signal_cache_bytes`, `fastwa_signal_cache_budget_bytes` | Fill and budget of the Signal key cache. |
| `fastwa_signal_cache_hits_total`, `fastwa_signal_cache_misses_total` | Key reads served from the cache and from SQLite. |
| `fastwa_outbox_bytes` | Bytes the outbox holds: sealed bodies plus 256 a row. Compaction starts past 1 GB. |
| `fastwa_outbox_undecodable_total` | Rows whose body could not be opened and that moved to dead letters. |
| `fastwa_outbox_commit_failed_total` | Failed attempts to queue an event from a session loop, which retries three times. |
| `fastwa_rss_bytes`, `fastwa_memory_used_bytes`, `fastwa_memory_limit_bytes` | Process and container memory. |
| `fastwa_disk_used_bytes`, `fastwa_disk_total_bytes` | The data volume. |
| `fastwa_last_backup_timestamp_seconds` | When a snapshot was last made and handed to `GET /api/v1/backup`, 0 when never. A backup that fails does not move it. |
| `fastwa_start_time_seconds`, `fastwa_time_seconds` | Process start and the worker's wall clock. |

`deploy/alerts.yml` is a Prometheus rule file with the thirteen alerts below. Each carries a `runbook` annotation that names the heading of this page that explains it; a test holds the two together.

Objectives: 99% of sends settle `sent` over any hour, and the oldest pending event is never older than 5 minutes. `FastwaSendsFailing` and `FastwaOutboxStalled` are the alerts for them.

| Alert | Fires when |
| --- | --- |
| `FastwaSessionsNotWorking` | More than 5% of the sessions that are not `STOPPED` are not `WORKING`, for 5 minutes. A session an operator stopped on purpose is left out, so it cannot keep the alert on. |
| `FastwaOutboxStalled` | The oldest pending event is more than 5 minutes old, for 1 minute. |
| `FastwaDeadLetters` | Any dead letter is held. List and replay them with [api/webhooks.md](api/webhooks.md#dead-letters). |
| `FastwaMemoryHigh` | Process memory is above 80% of the container limit, for 5 minutes. |
| `FastwaDiskHigh` | The data volume is above 85% full, for 5 minutes. |
| `FastwaSealed` | The worker has waited more than 2 minutes for its master key. |
| `FastwaBackupStale` | The last backup is more than 2 hours old and the process has run for more than 2 hours. |
| `FastwaClockDrift` | The worker's clock and the Prometheus server's differ by more than 2 seconds, for 2 minutes. |
| `FastwaDown` | Prometheus cannot scrape the worker, for 2 minutes. |
| `FastwaSeriesMissing` | `fastwa_webhook_dead_letters` or `fastwa_last_backup_timestamp_seconds` is absent, for 10 minutes. A page that drops a series would otherwise silence the alerts that read it. |
| `FastwaScrapeErrors` | The metrics page could not read a series and served the last good value. `fastwa_scrape_errors_total{series}` names it. |
| `FastwaClientOutdated` | Any session is `FAILED` with reason `client_outdated`. |
| `FastwaSendsFailing` | More than 5% of the sends over 10 minutes did not end `sent`, for 10 minutes, with traffic above one send in ten seconds. |

Load the file through `rule_files` in the Prometheus config, scrape the worker's metrics port as a job named `fastwa` (`FastwaDown` reads `up{job="fastwa"}`), and route the `severity` label in Alertmanager. The clock alert needs NTP on the Prometheus host too.

## Worker will not unseal

A worker that starts without `FASTWA_MASTER_KEY` is sealed and waits for `POST /api/v1/unseal`. Every restart seals it again, so check this first after one.

Signs: `FastwaSealed` fires after 2 minutes, `fastwa_sealed` is 1, and `GET /readyz` answers `503` with `{"status": "sealed"}`. Every keyed route answers `503`. `/ping`, `/healthz` and `/metrics` still answer.

1. Confirm the state with `curl -s $WORKER/readyz`.
2. Find out why the key did not arrive. Check that whatever sends `POST /api/v1/unseal` runs and can reach the worker.
3. Send the key by hand. Read it from standard input so it stays out of the process list and the shell history:

   ```
   printf '{"masterKey":"%s"}' "$MASTER_KEY" | curl -s -X POST $WORKER/api/v1/unseal \
     -H "X-Api-Key: $ADMIN_KEY" -H 'Content-Type: application/json' --data @-
   ```

4. `200` with `{"sealed": false}` means the store is open. Every session that was `WORKING` starts again, at most `FASTWA_CONCURRENT_STARTS` handshakes at a time, so 300 sessions take a few minutes. Watch `fastwa_sessions{status="WORKING"}` climb.
5. `403` means the key does not open this store, and the worker stays sealed. Usual causes: the key of another worker, a volume copied from another worker, or a master key that was replaced without rewrapping the store. Try the key that was in use when the volume was last unsealed. Do not delete the volume.

If no key that opens the store can be found, its sessions cannot be recovered. The Signal keys are sealed under a data key that only the master key unwraps, and a backup is sealed the same way. Start a worker on a new volume and pair each number again.

## Bulk logouts

WhatsApp unlinks a device when its owner removes it on the phone, and it restricts or bans accounts on its own terms. A worker moves such a session to `FAILED` and stops reconnecting. Many at once point at a shared cause, not at one account.

Signs: `FastwaSessionsNotWorking` fires, `fastwa_sessions{status="FAILED"}` jumps, and the webhook receives a `session.status` event with status `FAILED` for each session. Each event and each session object carries a `reason`; the values are in [sessions.md](api/sessions.md). `logged_out`, `banned`, `account_locked` and `stream_replaced` mean the session stopped reconnecting (start a `stream_replaced` one again once the other login is gone); the others retry on their own.

1. List them with `curl -s "$WORKER/api/v1/sessions?all=true" -H "X-Api-Key: $ADMIN_KEY"` and group them by `reason`. Sessions with status `STOPPED` were stopped on purpose and are not part of the incident.
2. Rule out the worker. If the `FAILED` sessions share a proxy, the proxy is the cause: a session with a proxy never connects directly and retries through the proxy only. Fix the proxy, then call `POST /api/v1/sessions/{name}/restart` for a few sessions at a time.
3. Do not restart a banned account in a loop. Every start is another login from the same client and can lengthen a temporary restriction. Wait for the time the phone shows, then restart once.
4. A session whose device was unlinked cannot reconnect. Call `POST /api/v1/sessions/{name}/logout`, which clears its keys and leaves the session `STOPPED` (its loop ended with the logout). Then call `POST /api/v1/sessions/{name}/start`, and pair it again with `GET /api/v1/{session}/auth/qr` or `POST /api/v1/{session}/auth/request-code`; the QR route answers `422` until the session waits in `SCAN_QR_CODE`.
5. Take a backup after each new pairing. Check that `fastwa_last_backup_timestamp_seconds` moved.
6. If every session of the worker failed within minutes and no phone shows an unlink or a ban, suspect a client version that WhatsApp retired. Leave the worker running, do not restart sessions in bulk, and ship a build whose library version fixes it.

## Outbox growing

Events wait in the outbox until the webhook answers `2xx`. A failing receiver costs disk, not memory. Past 1 GB of outbox the worker compacts delivered rows first, oldest first and in chunks of 5000, and never drops an undelivered one. It keeps the outbox size as a running total, so compaction reads no table to find it. A row whose body cannot be opened moves to the dead letters on the first poll that meets it, with one error line carrying only its id, and delivery goes on for every other session.

Signs: `FastwaOutboxStalled` fires when the oldest pending event is older than 5 minutes, `fastwa_outbox_pending` rises, and `fastwa_outbox_oldest_pending_seconds` grows.

1. Look at dead letters first. `fastwa_webhook_dead_letters` above 0, or `FastwaDeadLetters`, means the receiver is refusing events. A `4xx` other than `429` is dead-lettered at once and does not grow the outbox, so a pile of pending events means the receiver answers `5xx` or `429`, takes longer than 10 seconds, or cannot be reached.
2. From the worker's network, request the session's webhook URL. A URL that passed `FASTWA_WEBHOOK_ALLOW` when it was set but no longer resolves is a DNS or receiver problem.
3. Fix the receiver. FastWA retries after 1 second, 5 seconds, 30 seconds and 2 minutes, then every 5 minutes, so events drain by themselves once it answers `2xx`. Events of one chat go in order: a failing event holds back only the later events of its own chat.
4. An event still undelivered after 24 hours moves to dead letters. List them with `GET /api/v1/webhooks/dead` and replay them with `POST /api/v1/webhooks/dead/replay`; see [api/webhooks.md](api/webhooks.md#dead-letters). Replay only after the receiver is healthy, or the events fail again.
5. A healthy receiver that rejects every event with `4xx` usually checks the signature or the event age. Compare the worker's clock with the receiver's (`FastwaClockDrift`) and the receiver's HMAC key with the session's `hmac.key`. Replay once fixed.
6. If the volume fills first, follow [Disk full](#disk-full).

## Memory high

Process memory above 80% of the container limit. The worker stops taking sessions at the same mark. Read `fastwa_signal_cache_bytes` against its budget and `fastwa_sessions` for the session count. [Container size](configuration.md#container-size) says how many sessions a limit holds; if the count is above it, move sessions to another worker or raise the limit. A restart frees the key cache but brings every session back at once, so do it in a quiet hour.

## Clock drift

The worker's `fastwa_time_seconds` differs from the Prometheus server's clock. Webhook signatures carry a timestamp the receiver checks, so a drifting worker clock gets its events refused. Fix NTP on the node first, then on the Prometheus host.

## Worker down

`FastwaDown`, `FastwaSeriesMissing` or `FastwaScrapeErrors`. Open `/healthz` on the worker: `503` names the writer thread or the background task that ended, and the container restarts on its own. If `/healthz` answers `200` and the metrics port does not, check the `FASTWA_METRICS_BIND` network path. `fastwa_scrape_errors_total{series}` rising means the store answered a read with an error; look for a full disk or a failing volume.

## Client version retired

`FastwaClientOutdated` fires when WhatsApp refuses the library's client version. Leave the sessions alone: restarting them in bulk only repeats the refusal. Ship an image whose whatsapp-rust version is current, then roll it one worker at a time. The version is compiled in; there is no setting that changes it without a rebuild.

## Sends failing

`FastwaSendsFailing`. Read `fastwa_sends_total{kind,outcome}`: `refused` is WhatsApp answering with a code (a blocked recipient or an account restriction), `not_connected` is a session that is not `WORKING`, `unknown` is a send whose answer never came. `not_connected` for many sessions points at [Bulk logouts](#bulk-logouts); `unknown` points at the network path of the worker or its proxies. Look up one send with `GET /api/v1/sends/{key}`.

## Disk full

The worker reacts in two steps. At 85% of the volume it stops taking new sessions (`POST /api/v1/sessions` answers `503`), refuses media sends with `503`, and `/readyz` answers `503` with `{"status": "full"}`. Running sessions are untouched. At 95% it also stops acknowledging inbound messages, so WhatsApp holds them until there is room.

Signs: `FastwaDiskHigh` fires above 85%. `GET /api/v1/server/load` shows `disk.usedPercent`, `accepting` false and, from 95%, `acknowledging` false. The worker re-reads its usage every 5 seconds, so it recovers on its own once space is free.

1. See what uses the volume with `docker exec <container> du -sh /data/*`. The usual shares are `fastwa.db` and its `-wal` file (the store and the outbox), `spool` (media in flight) and any `fastwa.db.snapshot-*` file.
2. Delete any `fastwa.db.before-restore-*` file you no longer need. Leftover `fastwa.db.snapshot-*` files go at the next start.
3. Never delete `fastwa.db`, `fastwa.db-wal` or `fastwa.db-shm` of a running worker. That loses keys that were already acknowledged.
4. A large store usually means a large outbox: go to [Outbox growing](#outbox-growing) and get the receiver answering. SQLite reuses the space of deleted rows but the file does not shrink, so a drained outbox stops the growth and does not free the volume.
5. A large `spool` means media jobs were cut short. The folder is emptied at every start, so a restart at a quiet hour frees it. It is capped at `FASTWA_SPOOL_QUOTA_BYTES`, 2 GiB by default.
6. To get the room back, grow the volume, or restore the store onto a larger one. Take a snapshot with `GET /api/v1/backup` first. It answers `500` when there is no room to stage the file, so free a little space before asking. Then stop the worker and follow [Restore from a backup](#restore-from-a-backup) on the new volume with the same master key.
7. Check that `/readyz` answers `200` and `accepting` is true before placing sessions on the worker again.

## Upgrade a worker

Migrations run when the worker opens its store and only go forward. A build that finds a store newer than itself stops with `database schema version <found> is newer than the <supported> this build supports`, so an image swapped back after a migration cannot open the store.

1. Take a snapshot: `GET /api/v1/backup` with the `backup:export` key, and note `PRAGMA user_version` of the file (or the schema version in the release notes).
2. Deploy one worker. The worker opens its listeners only after its store is open and migrated, so nothing answers while a migration runs. The image's healthcheck has a 15 minute start period for that reason; a stack file that sets its own healthcheck needs a start period as long as the slowest migration in [Migrations](#migrations), or the orchestrator kills the worker mid-migration and the migration starts over. Wait for `/readyz` to answer `200` and for `fastwa_sessions{status="WORKING"}` to return to its count. A migration that rebuilds a table holds the writer while it runs: [Migrations](#migrations) lists what each one costs.
3. Check `fastwa_outbox_pending`, `fastwa_scrape_errors_total` and the log line `the store passed its full integrity check`.
4. Deploy the next worker.

Rollback: stop the worker, run `fastwa restore` with the snapshot of step 1 on the previous image digest, and unseal it. Rows written after the snapshot are lost, and the sessions that paired after it must pair again.

Set the orchestrator's automatic rollback off for FastWA workers, or read the release notes first: a release that carries a migration cannot be undone by swapping the image back, because the old image refuses the new store. A Swarm `failure_action: rollback` on such a release leaves the worker in a restart loop with every number on it offline until the snapshot is restored by hand.

## Migrations

| Migration | What it does | Cost at start |
| --- | --- | --- |
| `0017` | Four hot-path indexes. | Seconds on a small store; minutes with 7 days of recent ids and sends. |
| `0018` | Deletes rows whose session no longer exists, in every table with a `session` column. This is the clean-up of what `DELETE /api/v1/sessions/{name}` used to leave behind: Signal keys, dead letters, send rows, recent ids, file entries, chats, contacts and labels of removed numbers. It cannot be undone, which is the point. | One pass per table. |
| `0019` | Rebuilds `sessions`, `api_keys` (and `api_key_sessions`, `key_sends`) and `dead_letters` with status checks, foreign keys, `created_at_ms` and `updated_at_ms`, and millisecond names. A key's session list moves from a JSON column into `api_key_sessions`, so a deleted session leaves every key at once. | Small tables; seconds. |
| `0020`, `0021` | Rebuilds `signal_state` (foreign key) and `sends` (primary key led by the session, state and code checks). | Linear in rows; `sends` holds up to 7 days. |
| `0022` | Rebuilds `outbox`: `held` and a nullable `chat` replace two sentinel values, times are `_ms`, and the last failure is kept. Sequence numbers are kept, so a replayed dead letter never collides. | Linear in rows; up to the 1 GB cap. |
| `0023` | Creates `recent_messages_v2` beside `recent_messages`. Every new row is written to both. Once the new table has held 7 days of rows, the hourly sweep drops the old one and renames the new one in a single write, with no restart and no index build (the new table keeps its index names); a store whose old table is empty at start does it at once. | Seconds. |
| `0024` | Rebuilds `inbound_files` with a foreign key. | Small. |
| `0025` | Renames `chats.last_at` to `last_at_secs`. | Instant. |

At the first start after migration `0017`, a store created before `auto_vacuum` was `INCREMENTAL` runs one `VACUUM`. It needs free disk equal to the database and holds the listener closed for as long as it takes; plan it with the restart. After it, compaction returns freed pages to the volume and the backup route writes the snapshot with `VACUUM INTO`, so a snapshot holds the live pages and no free ones.

## Upgrades that drop rows

Migrations run when the worker opens the store. Several of them delete rows: `0010`, `0011`, `0014` and `0015` because the new code cannot read the old format, and `0018` because it removes the rows of sessions that no longer exist. No production worker held rows in that format when they were written. Take a snapshot first, as for any upgrade.

- `0014_sends_by_key.sql` empties the send ledger. Its rows had no API key or session, so a replay under the new rules could not match them. A send that was `pending` is not settled at start, and a key that was `sent` can be used again.
- `0017_hot_path_indexes.sql` deletes nothing. It builds four indexes in one transaction at start, and the writer is not available while it runs. Rehearse it on a restored snapshot: on a store that holds 7 days of recent ids and sends, it takes minutes, so deploy it in the restart window the upgrade already needs.
- `0015_pending_inbound_stamp.sql` deletes the `pending_inbound` Signal rows. Rows written before the timestamp prefix have no prefix, so the code read the first 8 bytes of the message as a time and cut them from the payload. A message that was decrypted but not yet committed when the worker stopped is not replayed from that row.

## Soak

The soak in `tests/drills/soak.rs` ([drills](drills.md#soak)) runs 300 sessions in one worker process against the fake `Protocol`. It measures what FastWA itself holds per session. The whatsapp-rust per-client caches are not in these numbers, because the fake replaces the library. Read them from `fastwa_rss_bytes` on a worker that serves real numbers.

Setup of the runs below: the gate container's Linux on Docker Desktop, `docker run --memory 1g --cpus 2`, a release build without LTO, 20 inbound messages and 5 API sends per second across the 300 sessions, webhooks to a receiver in the test.

Runs before the fixes, on the commit `test(drills): soak`:

| Run | RSS with sessions up | After warm-up | End | Result |
| --- | --- | --- | --- | --- |
| 60 s smoke, `MALLOC_ARENA_MAX=2` | 27.7 MB | 34.0 MB (15 s) | 34.9 MB | Passed: 1188 events in, 1188 out, none duplicated, 295 sends. |
| 60 s smoke, default malloc | 30.4 MB | 34.5 MB (15 s) | 77.4 MB | Failed on growth. |
| 1 h, default malloc | 30.9 MB | n/a | 358 MB at 9.5 min | Stopped by hand at 9.5 min: it grew 30 to 358 MB, about 34 MB a minute, and would have hit the 1 GiB limit. |
| 1 h, `MALLOC_ARENA_MAX=2` | 27.8 MB | 146.0 MB (15 min) | 167.6 MB | Failed: RSS grew 30.4% from the post warm-up mean to the end mean, and 3 of 69,847 events arrived twice. |

Runs after the fixes, which are the admin key check without Argon2 (`fix(auth)`), `MALLOC_ARENA_MAX=2` as the image sets it, and the webhook sender (`fix(webhooks)`):

| Run | RSS with sessions up | After warm-up | End | Result |
| --- | --- | --- | --- | --- |
| 60 s smoke | 11.8 MB | 14.3 MB (15 s) | 15.5 MB | Passed: growth 8.4%, 1201 events in, 1201 out, none duplicated, 301 sends. |
| 1 h, 15 min warm-up | 9.9 MB | 23.5 MB (15 min) | 29.0 MB | Failed the 10% rule: growth 27.5% of a 22.7 MB base, a rise of 5.5 MB. 71,384 events in, 71,384 out, none duplicated, 16,946 sends. |
| 1 h, default malloc | 11.3 MB | 31.7 MB (15 min) | 44.3 MB at 16.5 min | Stopped by hand: the thread count went from 19 to 38 and RSS rose 13 MB in 90 s. The run had not set `MALLOC_ARENA_MAX`, which the image sets. |

The process held 2.0 MB before the first session. In the 1 h run after the fixes, RSS sampled every 30 s, by 10 minute window:

| Minutes | 0 | 10 | 20 | 30 | 40 | 50 |
| --- | --- | --- | --- | --- | --- | --- |
| Mean MB | 20.9 | 23.3 | 25.1 | 29.0 | 29.0 | 29.0 |

The series has no swings. It sat between 22.8 and 24.4 MB from minute 4 to minute 23, rose in two steps to 29.7 MB by minute 31, and then stayed within 0.03 MB until the end, 29 minutes. The rise coincided with the WAL file growing from 4.1 to 4.6 MB and the database passing about 30 MB. SQLite gives the writer and each of the 4 readers a page cache, so a cap of about 10 MB that fills as the database grows would explain it, but the run did not prove that. The 10% rule compares the first 10 samples after the warm-up with the last 10, and a one-time step of 5.5 MB is 27.5% of a 22.7 MB base, so the rule fails on a shape that is flat. The plan's 6 h run with a 1 h warm-up is the check that settles it. It has not been done.

All 71,384 inbound events reached the receiver once. All 16,946 sends answered 201 and reached the protocol once each. The database file held 70.9 MB at the end. The 3 repeated events of the first 1 h run came from the webhook sender, see [Repeated webhook events](#repeated-webhook-events).

### Per-session memory

Before the fixes, with sessions up, RSS minus the 1.9 MB start was 25.9 MB, or 88 KB per session. About 19.5 MB of that was one Argon2 block, so FastWA's own state was about 20 KB per session. After the fixes the block is gone: sessions up is 9.9 MB, 7.9 MB over the 2.0 MB start, or 27 KB per session. The heap profile of the earlier run agrees: 4.5 MB live at the end, 15 KB per session. The design budgets 3 MB per session. The gap is the library, which the production workers have to size.

### In a 384 MiB container

2026-11-30, the commit `fix(media): conversion lane` and its parents. `docker run --memory 384m --memory-swap 384m --cpus 1`, the soak at 300 sessions for 15 minutes with a 5 minute warm-up, `MALLOC_ARENA_MAX=2`, cgroup v1 on Docker Desktop (the kernel reports `memory.usage_in_bytes`, which production's cgroup v2 reports as `memory.current`).

| Measure | Value |
| --- | --- |
| Process RSS, sessions up | 11.7 MB |
| Process RSS at the end | 21.1 MB (33 KB a session; growth after warm-up 7.3%) |
| Container peak, `memory.max_usage_in_bytes` | 44.8 MB, of which about 21 MB page cache and 18 MB anonymous |
| `memory.failcnt`, `oom_kill` | 0, 0 |
| Events | 17,858 in, 17,858 out, none duplicated; 3,997 sends, none failed |

One video conversion, measured with the image's ffmpeg on a 26.6 MB 1080p WebM of 36 seconds: ffmpeg's resident set peaked at 127.8 MB, it took 75 seconds on 2 CPUs, and `/scratch` held the 26.6 MB input and the 23.5 MB output. The container peak was 214 MB during the run. Under the sandbox's 512 MiB address-space limit the same input failed with exit status 245 both times it ran, the full conversion and a 2-second cut of it, while a 640 MiB limit passed and a 768 MiB one failed again. The limit caps address space, which ffmpeg's threads and codecs reserve far beyond what they use, so it says nothing about the memory a conversion needs. Whether 1080p input should convert at all under that limit is tracked in [open-work.md](open-work.md). [Container size](configuration.md#container-size) turns these into limits: 192 MiB of ffmpeg memory and 128 MiB of scratch.

### Owners of the bytes

From a 150 s run with `dhat` as the allocator, 10 inbound and 2 sends per second, grouped by the innermost frame in our own code. Live at the end, 4.5 MB in total:

| Owner | Live at end | Per session | What it is |
| --- | --- | --- | --- |
| `tests/support/fakes.rs` | 2.79 MB | 9.3 KB | The fake protocol's 16 slot event channel for each session. The real adapter has its own channel in this place. |
| `fastwa-server/src/webhooks.rs` | 0.83 MB | 2.8 KB | Per-session state of the webhook sender. |
| `fastwa-server/src/supervisor.rs` | 0.67 MB | 2.2 KB | The task that runs each session. |
| `tests/drills/soak.rs` | 0.10 MB | 0.3 KB | The test's own receiver and counters. |
| `fastwa-core/src/sessions.rs`, `fastwa-core/src/domain.rs` | 0.06 MB | 0.2 KB | Session state and names. |

Nothing in `fastwa-store` is live per session: the store cache holds no Signal keys, because the fake protocol creates none. The outbox is on disk; its rows do not stay in memory.

At the heap's peak of 24.9 MB, 19.9 MB belonged to `fastwa-store/src/keys.rs`: the Argon2 block (19 MiB) that checked an API key. That block was not per session, and no request allocates it any more.

### Memory that the process kept after Argon2

Before the fix, a request with the worker key that had not been checked in the last 30 seconds ran Argon2, which allocates 19 MiB, on a tokio blocking thread. The allocator freed it, but glibc kept the pages: each blocking thread has its own malloc arena, and the arenas are limited by the host's core count, not by `--cpus`. RSS grew by about 20 MB every 30 seconds until each blocking thread had kept a block.

The worker now compares a request against an HMAC of the key held in memory, so a request runs no Argon2. Argon2 runs once at each start and once for each worker key rotation. The image also sets `MALLOC_ARENA_MAX=2`, so glibc keeps at most two arenas whatever the host's core count. Without the setting, the run after the fixes still rose 13 MB in 90 seconds when its blocking threads doubled from 19 to 38. The soak must run with `-e MALLOC_ARENA_MAX=2` to match the image.

### Repeated webhook events

The first 1 h run delivered 3 of 69,847 events twice to a receiver that always answered `204`. The cause was in the sender. Each poll read the due rows from the outbox, then launched every row that was not in the set of events in flight. A delivery that finished between the read and the launch had already marked its row delivered and left the set, so the stale snapshot still held it and the sender posted it again. Delivery is at least once, but this was not a retry. The soak receiver's accounting was right.

A finished event now stays in the set until the start of the next poll, and a snapshot taken after that point no longer holds it. `tests/webhooks/delivery.rs` queues 2000 events across 20 sessions while the poll runs and advances the fake clock. Before the fix it sent 2270 to 3344 requests in 4 of 4 runs. After the fix it sends 2000 in every run, and the 1 h soak delivered 71,384 of 71,384 once each.
