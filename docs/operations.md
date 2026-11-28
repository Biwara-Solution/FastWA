# Operations

What an operator does with a running worker: backups, metrics and alerts, and five incident runbooks.

| Incident | Runbook |
| --- | --- |
| `/readyz` answers `503` and the worker is sealed | [Worker will not unseal](#worker-will-not-unseal) |
| Many sessions left `WORKING` at once | [Bulk logouts](#bulk-logouts) |
| Webhook events pile up | [Outbox growing](#outbox-growing) |
| The data volume is nearly full | [Disk full](#disk-full) |
| The volume is lost or the store is corrupt | [Restore from a backup](#restore-from-a-backup) |

Each runbook starts from an alert or a metric in [Metrics and alerts](#metrics-and-alerts). Commands use `$WORKER` for the worker's address and `$ADMIN_KEY` for the value of `WAHA_API_KEY`.

## Backups

`GET /api/v2/backup` streams a snapshot of the store made with SQLite's online backup, so the worker keeps serving while it runs. It needs the admin key or a key with the scope `backup:export`, and every call writes an audit row in the `audit` table. See [api/keys.md](api/keys.md#get-apiv2backup).

The snapshot holds the same encrypted columns as the live store: Signal keys, outbox bodies, HMAC keys and proxy credentials are sealed under the data key, and the data key is wrapped by `FASTWA_MASTER_KEY`. Anything that holds a snapshot and the master key holds every session's keys, so store snapshots where only the backup job can read them. Names, webhook URLs and session config are not sealed.

The snapshot is staged as `fastwa.db.snapshot-<hex>` next to the database, streamed, and deleted as soon as it is open. A crash mid-request can leave one behind; the worker deletes any such file when it starts.

## Restore from a backup

```
docker run --rm -v <volume>:/data -v <snapshot dir>:/in:ro \
  -e WAHA_API_KEY=<admin key> ghcr.io/biwara-solution/fastwa:<tag> restore /in/<snapshot>
```

`fastwa restore <file>` reads the same environment as the worker, because it takes the data directory from `FASTWA_DATA_DIR`. It does three things in order:

1. Checks the snapshot: it must pass `PRAGMA integrity_check`, carry a FastWA schema version, and not be newer than the version this build supports.
2. Copies it to a staging file, so a failed restore leaves no half-written store and keeps the old one.
3. Moves an existing `fastwa.db` aside as `fastwa.db.before-restore-<unix seconds>`, with its `-wal` and `-shm` files, logs where it went, and renames the staging file to `fastwa.db`. Delete the old copy once the restored worker is healthy.

Then start the worker with the master key that sealed the snapshot. A different master key fails at unseal with `403` and changes nothing. Sessions that were `WORKING` at snapshot time resume on their own. A message that arrived after the snapshot and no longer decrypts is recovered through WhatsApp's retry receipts.

## Metrics and alerts

`GET /metrics` answers in the Prometheus text format on port 9090, a separate listener from the API (`FASTWA_METRICS_BIND`). It needs no key, answers while the worker is sealed, and never carries a session name, chat id, phone number or key: the only label is `status` on `fastwa_sessions`.

| Series | Meaning |
| --- | --- |
| `fastwa_sessions{status}` | Sessions by status, with every status present. |
| `fastwa_sealed` | 1 while the store waits for the master key. |
| `fastwa_accepting` | 1 while the worker takes new sessions. |
| `fastwa_outbox_pending` | Events waiting for delivery. |
| `fastwa_outbox_oldest_pending_seconds` | Age of the oldest of them, 0 when none waits. |
| `fastwa_webhook_dead_letters` | Dead-lettered events that nobody has replayed. |
| `fastwa_webhook_dead_total` | Events moved to dead letters since the process started. |
| `fastwa_rss_bytes`, `fastwa_memory_used_bytes`, `fastwa_memory_limit_bytes` | Process and container memory. |
| `fastwa_disk_used_bytes`, `fastwa_disk_total_bytes` | The data volume. |
| `fastwa_last_backup_timestamp_seconds` | When `GET /api/v2/backup` last answered, 0 when never. |
| `fastwa_start_time_seconds`, `fastwa_time_seconds` | Process start and the worker's wall clock. |

`deploy/alerts.yml` is a Prometheus rule file with the eight alerts of the design:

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

Load the file through `rule_files` in the Prometheus config and route the `severity` label in Alertmanager. The clock alert needs NTP on the Prometheus host too.

## Worker will not unseal

A worker that starts without `FASTWA_MASTER_KEY` is sealed and waits for `POST /api/v2/unseal`. Every restart seals it again, so check this first after one.

Signs: `FastwaSealed` fires after 2 minutes, `fastwa_sealed` is 1, and `GET /readyz` answers `503` with `{"status": "sealed"}`. Every keyed route answers `503`. `/ping`, `/healthz` and `/metrics` still answer.

1. Confirm the state with `curl -s $WORKER/readyz`.
2. Find out why the key did not arrive. In Wavely the probe loop sends it, so check that the loop runs and can read the worker's sealed key. A worker that only the loop's network can reach gets no key from anywhere else.
3. Send the key by hand. Read it from standard input so it stays out of the process list and the shell history:

   ```
   printf '{"masterKey":"%s"}' "$MASTER_KEY" | curl -s -X POST $WORKER/api/v2/unseal \
     -H "X-Api-Key: $ADMIN_KEY" -H 'Content-Type: application/json' --data @-
   ```

4. `200` with `{"sealed": false}` means the store is open. Every session that was `WORKING` starts again, at most `FASTWA_CONCURRENT_STARTS` handshakes at a time, so 300 sessions take a few minutes. Watch `fastwa_sessions{status="WORKING"}` climb.
5. `403` means the key does not open this store, and the worker stays sealed. Usual causes: the key of another worker, a volume copied from another worker, or a master key that was replaced without rewrapping the store. Try the key that was in use when the volume was last unsealed. Do not delete the volume.

If no key that opens the store can be found, its sessions cannot be recovered. The Signal keys are sealed under a data key that only the master key unwraps, and a backup is sealed the same way. Start a worker on a new volume and pair each number again.

## Bulk logouts

WhatsApp unlinks a device when its owner removes it on the phone, and it restricts or bans accounts on its own terms. A worker moves such a session to `FAILED` and stops reconnecting. Many at once point at a shared cause, not at one account.

Signs: `FastwaSessionsNotWorking` fires, `fastwa_sessions{status="FAILED"}` jumps, and Wavely receives a `session.status` event with status `FAILED` for each session. Each event and each session object carries a `reason`; the values are in [sessions.md](api/sessions.md). `logged_out`, `banned` and `account_locked` mean the session stopped reconnecting; the others retry on their own.

1. List them with `curl -s "$WORKER/api/sessions?all=true" -H "X-Api-Key: $ADMIN_KEY"` and group them by `reason`. Sessions with status `STOPPED` were stopped on purpose and are not part of the incident.
2. Rule out the worker. If the `FAILED` sessions share a proxy, the proxy is the cause: a session with a proxy never connects directly and retries through the proxy only. Fix the proxy, then call `POST /api/sessions/{name}/restart` for a few sessions at a time.
3. Do not restart a banned account in a loop. Every start is another login from the same client and can lengthen a temporary restriction. Wait for the time the phone shows, then restart once.
4. A session whose device was unlinked cannot reconnect. Call `POST /api/sessions/{name}/logout`, which clears its keys and waits in `SCAN_QR_CODE`, then pair it again with `GET /api/{session}/auth/qr` or `POST /api/{session}/auth/request-code`.
5. After each new pairing Wavely takes a backup. Check that `fastwa_last_backup_timestamp_seconds` moved.
6. If every session of the worker failed within minutes and no phone shows an unlink or a ban, suspect a client version that WhatsApp retired. Leave the worker running, do not restart sessions in bulk, and ship a build whose library version fixes it.

## Outbox growing

Events wait in the outbox until the webhook answers `2xx`. A failing receiver costs disk, not memory. Past 1 GB of outbox the worker compacts delivered rows first and never drops an undelivered one.

Signs: `FastwaOutboxStalled` fires when the oldest pending event is older than 5 minutes, `fastwa_outbox_pending` rises, and `fastwa_outbox_oldest_pending_seconds` grows.

1. Look at dead letters first. `fastwa_webhook_dead_letters` above 0, or `FastwaDeadLetters`, means the receiver is refusing events. A `4xx` other than `429` is dead-lettered at once and does not grow the outbox, so a pile of pending events means the receiver answers `5xx` or `429`, takes longer than 10 seconds, or cannot be reached.
2. From the worker's network, request the session's webhook URL. A URL that passed `FASTWA_WEBHOOK_ALLOW` when it was set but no longer resolves is a DNS or receiver problem.
3. Fix the receiver. FastWA retries after 1 second, 5 seconds, 30 seconds and 2 minutes, then every 5 minutes, so events drain by themselves once it answers `2xx`. Events of one chat go in order: a failing event holds back only the later events of its own chat.
4. An event still undelivered after 24 hours moves to dead letters. List them with `GET /api/v2/webhooks/dead` and replay them with `POST /api/v2/webhooks/dead/replay`; see [api/webhooks.md](api/webhooks.md#dead-letters). Replay only after the receiver is healthy, or the events fail again.
5. A healthy receiver that rejects every event with `4xx` usually checks the signature or the event age. Compare the worker's clock with the receiver's (`FastwaClockDrift`) and the receiver's HMAC key with the session's `hmac.key`. Replay once fixed.
6. If the volume fills first, follow [Disk full](#disk-full).

## Disk full

The worker reacts in two steps. At 85% of the volume it stops taking new sessions (`POST /api/sessions` answers `503`), refuses media sends with `503`, and `/readyz` answers `503` with `{"status": "full"}`. Running sessions are untouched. At 95% it also stops acknowledging inbound messages, so WhatsApp holds them until there is room.

Signs: `FastwaDiskHigh` fires above 85%. `GET /api/v2/server/load` shows `disk.usedPercent`, `accepting` false and, from 95%, `acknowledging` false. The worker re-reads its usage every 5 seconds, so it recovers on its own once space is free.

1. See what uses the volume with `docker exec <container> du -sh /data/*`. The usual shares are `fastwa.db` and its `-wal` file (the store and the outbox), `spool` (media in flight) and any `fastwa.db.snapshot-*` file.
2. Delete any `fastwa.db.before-restore-*` file you no longer need. Leftover `fastwa.db.snapshot-*` files go at the next start.
3. Never delete `fastwa.db`, `fastwa.db-wal` or `fastwa.db-shm` of a running worker. That loses keys that were already acknowledged.
4. A large store usually means a large outbox: go to [Outbox growing](#outbox-growing) and get the receiver answering. SQLite reuses the space of deleted rows but the file does not shrink, so a drained outbox stops the growth and does not free the volume.
5. A large `spool` means media jobs were cut short. The folder is emptied at every start, so a restart at a quiet hour frees it. It is capped at `FASTWA_SPOOL_QUOTA_BYTES`, 2 GiB by default.
6. To get the room back, grow the volume, or restore the store onto a larger one. Take a snapshot with `GET /api/v2/backup` first. It answers `500` when there is no room to stage the file, so free a little space before asking. Then stop the worker and follow [Restore from a backup](#restore-from-a-backup) on the new volume with the same master key.
7. Check that `/readyz` answers `200` and `accepting` is true before Wavely places sessions on the worker again.

## Upgrades that drop rows

Migrations run when the worker opens the store. Two of them delete rows because the new code cannot read the old format. No production worker held rows in that format when they were written. Take a snapshot first, as for any upgrade.

- `0014_sends_by_key.sql` empties the send ledger. Its rows had no API key or session, so a replay under the new rules could not match them. A send that was `pending` is not settled at start, and a key that was `sent` can be used again.
- `0015_pending_inbound_stamp.sql` deletes the `pending_inbound` Signal rows. Rows written before the timestamp prefix have no prefix, so the code read the first 8 bytes of the message as a time and cut them from the payload. A message that was decrypted but not yet committed when the worker stopped is not replayed from that row.

