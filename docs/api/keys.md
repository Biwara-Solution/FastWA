# API keys and unseal

Every route except `GET /ping`, `GET /healthz` and `GET /readyz` needs an API key in the `X-Api-Key` header. This page covers the key check, the limits that apply to every route, and the route that unseals a worker.

## Authenticating

Request header:

```
X-Api-Key: <key>
```

The worker key is the value of `WAHA_API_KEY`. It is hashed with Argon2id into the store at every start and compared in constant time. It is an admin key: it may call every route.

A key that checked out is remembered for 30 seconds, so a request does not pay for a hash. A key revoked in the store, or a worker key changed by a restart, stays valid on a running worker for up to 30 seconds.

A key with scopes is refused with `403` on every route except the one its scope names. The only scope checked today is `backup:export`, which opens `GET /api/v2/backup` and nothing else. The `v2/keys` routes will check every scope.

## Limits on every route

| Limit | Default | Setting |
| --- | --- | --- |
| JSON body size | 1 MB | `FASTWA_MAX_BODY_BYTES` |
| JSON nesting depth | 32 levels | fixed |
| Requests per key | 100 per second, burst 200 | `FASTWA_RATE_LIMIT_PER_SECOND`, `FASTWA_RATE_LIMIT_BURST` |

## Error body

Every error has this shape. `message` never contains a key, a body field or a phone number.

```json
{"statusCode": 401, "message": "Unauthorized", "error": "Unauthorized"}
```

## Errors on any route

| Status | When |
| --- | --- |
| `400` | The body is not valid JSON, cannot be read, or nests deeper than 32 levels. |
| `401` | `X-Api-Key` is missing or does not match a key. Unknown paths also answer `401` without a key. |
| `403` | The key is not the admin key and does not hold the scope this route needs. |
| `413` | The body is larger than `FASTWA_MAX_BODY_BYTES`. |
| `422` | The body is JSON but does not fit the route's shape. |
| `429` | The key used more requests than its rate allows. `Retry-After` gives whole seconds. |
| `503` | The store is sealed and the route is not `POST /api/v2/unseal`. |

## POST /api/v2/unseal

Delivers the master key to a worker that started sealed. This is the only route besides `/ping`, `/healthz` and `/readyz` that answers while the store is sealed. It also needs the admin key.

Request:

```json
{"masterKey": "<64 hex characters>"}
```

Unknown fields are refused.

Response `200`:

```json
{"sealed": false}
```

Sending the key to a worker that is already unsealed checks it against the store and answers `200` when it matches.

A successful call starts every stored session whose status is `WORKING`, the same way a worker that boots with `FASTWA_MASTER_KEY` does. Sessions already running are left alone.

| Status | When |
| --- | --- |
| `403` | The master key does not open this store. The store stays as it was. |
| `422` | `masterKey` is missing, is not 64 hex characters, or another field is present. |

## GET /api/v2/backup

Streams a consistent snapshot of the worker's SQLite store, made with SQLite's online backup, while the worker keeps running. Needs the admin key or a key with the scope `backup:export`. Every call that passes the key check writes one audit row with the key id and the action `backup.export`.

Request: no body.

Response `200`: the database file, `Content-Type: application/vnd.sqlite3`. Secrets inside it are encrypted under the worker's data key, which is wrapped by `FASTWA_MASTER_KEY`. Load it with `fastwa restore`; see [operations.md](../operations.md#restore-from-a-backup).

| Status | When |
| --- | --- |
| `401` | `X-Api-Key` is missing or unknown. |
| `403` | The key is neither the admin key nor a key with `backup:export`. |
| `503` | The store is sealed. |
| `500` | The snapshot could not be written, for example because the disk is full. |
