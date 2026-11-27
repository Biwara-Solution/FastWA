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
