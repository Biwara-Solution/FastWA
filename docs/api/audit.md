# Audit log

FastWA writes one audit row for each operator action that hands out keys or moves data: a key create, rotate or revoke (`key.create`, `key.rotate`, `key.revoke`, `webhook_key.rotate`), a master key rotation (`master_key.rotate`), a backup export, a session export, confirm, rollback or import, and a dead-letter replay or discard (`webhooks.dead.replay`, `webhooks.dead.discard`). The row is written in the same commit as the change, so a change without its row cannot persist and a row without its change cannot either (a backup export writes its row first, because the snapshot is streamed afterwards). This page describes the route that reads them.

A row holds the key that made the call and the action. It never holds a secret, a message, a chat id or a phone number. The `subject` is a session name, or empty. The worker deletes rows older than `FASTWA_AUDIT_RETENTION_DAYS` (default 90) once an hour; see [configuration.md](../configuration.md).

## GET /api/v1/audit

Lists audit rows, newest first. It answers only to the admin key, so no scope opens it.

Request query: `limit` is 1 to 1000, default 100. `before` is a row `id`; only rows with a lower `id` are listed. To read the next page, send the `id` of the last row you got as `before`. An empty list means there are no more rows.

Response `200`:

```json
[
  {"id": 12, "at": 1790000008000, "keyId": "admin", "action": "backup.export", "subject": ""},
  {"id": 11, "at": 1790000001000, "keyId": "0f3a9c51d27be648", "action": "session.export", "subject": "alpha"}
]
```

`at` is Unix milliseconds. `keyId` is `admin` for the worker key and the key id for a scoped key.

| Status | When |
| --- | --- |
| `401` | `X-Api-Key` is missing or unknown. |
| `403` | The key is not the admin key. |
| `422` | `limit` is not a number from 1 to 1000, or `before` is not a number. |
