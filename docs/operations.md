# Operations

What an operator does with a running worker. The incident runbooks are written in task 2.17; this page holds the procedures the code already supports.

## Backups

`GET /api/v2/backup` streams a snapshot of the store made with SQLite's online backup, so the worker keeps serving while it runs. It needs the admin key or a key with the scope `backup:export`, and every call writes an audit row in the `audit` table. See [api/keys.md](api/keys.md#get-apiv2backup).

The snapshot holds the same encrypted columns as the live store: Signal keys, outbox bodies, HMAC keys and proxy credentials are sealed under the data key, and the data key is wrapped by `FASTWA_MASTER_KEY`. Anything that holds a snapshot and the master key holds every session's keys, so store snapshots where only the backup job can read them. Names, webhook URLs and session config are not sealed.

The snapshot is staged as `fastwa.db.snapshot-<hex>` next to the database, streamed, and deleted as soon as it is open. A crash mid-request can leave one behind; delete any such file.

## Restore from a backup

```
docker run --rm -v <volume>:/data -v <snapshot dir>:/in:ro \
  -e WAHA_API_KEY=<admin key> ghcr.io/biwara-solution/fastwa:<tag> restore /in/<snapshot>
```

`fastwa restore <file>` reads the same environment as the worker, because it takes the data directory from `FASTWA_DATA_DIR`. It does three things in order:

1. Refuses to run when `fastwa.db` already exists in the data directory. Move or delete the old store first, together with its `-wal` and `-shm` files.
2. Checks the snapshot: it must pass `PRAGMA integrity_check`, carry a FastWA schema version, and not be newer than the version this build supports.
3. Copies it to a staging file and renames that to `fastwa.db`, so a failed restore leaves no half-written store.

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
