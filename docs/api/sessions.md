# Sessions

Create, read, change, start, stop and delete WhatsApp sessions. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

A session name is 1 to 54 characters from `a-z`, `A-Z`, `0-9`, `-` and `_`. The names `import`, `keys` and `sends` are reserved, because they are also path segments under `/api/v1`.

## Session object

Every route that returns a session returns this shape.

```json
{
  "name": "alpha",
  "status": "STOPPED",
  "config": {
    "metadata": {"org": "1"},
    "webhooks": [
      {
        "url": "http://channels:8080/hooks/alpha",
        "events": ["message", "session.status"],
        "retries": {"policy": "exponential", "delaySeconds": 2, "attempts": 5}
      }
    ]
  },
  "presence": null,
  "timestamps": {"activity": null},
  "assignedWorker": "worker-1",
  "me": {"id": "628000000001@c.us", "pushName": "Toko Contoh"}
}
```

`status` is one of `STOPPED`, `STARTING`, `SCAN_QR_CODE`, `WORKING` and `FAILED`. The HMAC key and the proxy are stored encrypted and never returned. `me` is the linked account: `id` is its number as `<number>@c.us` and `pushName` is its WhatsApp display name, which is empty when the account has none. It is present while `status` is `WORKING` and left out in every other status. The worker also keeps it in the store, encrypted, and clears it when the session leaves `WORKING`.

`reason` says why the session is `FAILED`. It is one of the fixed values below, present only while `status` is `FAILED`, and left out in every other status. A logout from the phone, a ban and a lock end in `FAILED` too, so the reason is there and the session does not reconnect. A session you stop or log out yourself has no reason. The `session.status` webhook carries the same field in its payload, see [webhooks.md](webhooks.md). FastWA never puts library error text, a number or a chat id in it. The worker keeps the reason in the store, encrypted, so a session that was `FAILED` when the worker stopped is still `FAILED` with its reason after the next start, and `GET /api/v1/sessions` without `all=true` lists it.

| `reason` | When |
| --- | --- |
| `proxy_unreachable` | The session's proxy refused or did not answer. The session retries through the proxy only. |
| `connect_refused` | WhatsApp refused the connection with a code FastWA does not map to a ban or a logout. The session retries. |
| `connection_lost` | The connection dropped or closed. The session retries. |
| `start_failed` | The worker could not start the session, for example because it could not read the session's proxy, or the session got no QR code and no connection within `FASTWA_START_DEADLINE_SECONDS` (60 by default). The session retries. |
| `client_outdated` | WhatsApp says the client version is too old. The session retries. |
| `stream_replaced` | The same account logged in somewhere else. The session stays `FAILED` and does not retry; start it again once the other login is gone. |
| `pair_failed` | Linking the phone failed. The session retries. |
| `qr_expired` | The QR codes ran out before anyone scanned one. The session retries. |
| `logged_out` | The account was logged out from the phone or by WhatsApp. The session stays `FAILED` until you start it again, and it needs a new scan. |
| `banned` | WhatsApp banned the number, temporarily or not. The session stays `FAILED`. |
| `account_locked` | WhatsApp locked the account. The session stays `FAILED`. |

Before a session that failed with one of the retrying reasons waits for its next attempt, the worker closes its WhatsApp client, so a failed session holds no connection and no reconnect loop of its own while it waits. Each change of status is written to the store before the worker reports it. If the store refuses the write, the worker tries again up to 5 times with the same growing delay, and then closes the client and ends the session loop. The session then reads `FAILED` in memory while the store keeps its last saved status; call `POST /api/v1/sessions/{name}/start` to run it again.

## Session config

| Field | Meaning |
| --- | --- |
| `metadata` | Text keys and text values, copied into every webhook. |
| `webhooks` | At most one entry. `url` is required. `events` may hold `message`, `message.any`, `message.ack`, `message.edited`, `message.revoked`, `message.reaction`, `presence.update` and `session.status`. `hmac.key` signs the body. `retries.policy` is `linear`, `exponential` or `constant`. |
| `proxy` | `server` is required: `host:port`, optionally behind `socks5://`, `socks5h://` or `http://`. A bare `host:port` is an HTTP CONNECT proxy. `username` and `password` are optional. The worker refuses a proxy whose address is loopback, link-local or a cloud metadata address, both when the session is saved (an IP in `proxy.server`) and when the WebSocket dials (a name that resolves to one), unless `FASTWA_WEBHOOK_ALLOW` names that exact IP. A session with a proxy never connects directly: if the proxy cannot be reached the session goes to `FAILED` with reason `proxy_unreachable` and retries through the proxy only. |

The webhook `url` must match `FASTWA_WEBHOOK_ALLOW`; see [configuration.md](../configuration.md#webhook-allowlist).

## POST /api/v1/sessions

Creates a session, and starts it when `start` is true.

Request:

```json
{"name": "alpha", "start": true, "config": {"metadata": {"org": "1"}, "webhooks": [{"url": "http://channels:8080/hooks/alpha", "events": ["message"], "hmac": {"key": "..."}}]}}
```

`name` is required. `start` defaults to false. `config` is optional.

Response `201`: the session object. With `start` true the status is `STARTING`.

| Status | When |
| --- | --- |
| `409` | A session with this name exists. Nothing changes. |
| `503` | The worker is at 80% of its memory limit or 85% of its disk, or it is draining. Place the session on another worker. See [GET /api/v1/server/load](server.md#get-apiv1serverload). |
| `422` | `name` is missing or not valid, the webhook host is not allowed, there is more than one webhook, an event or retry policy is unknown, `proxy.server` is empty, is not `host:port` with a supported scheme, or names a loopback, link-local or metadata IP, or a field has the wrong type. |

## GET /api/v1/sessions

Lists sessions, ordered by name. Without `all=true` it leaves out `STOPPED` sessions.

Request query: `all` is `true` or `false`.

Response `200`: an array of session objects. A scoped key sees only the sessions in its list.

| Status | When |
| --- | --- |
| `422` | `all` is neither `true` nor `false`. |

## GET /api/v1/sessions/{name}

Response `200`: the session object.

Request: no body.

| Status | When |
| --- | --- |
| `404` | No session has this name. |

## PUT /api/v1/sessions/{name}

Replaces the config, the webhook key and the proxy: a config without `hmac.key` removes the stored key and one without `proxy` removes the stored proxy. A key that is not the worker key may not send `hmac` or `proxy`, and its update keeps the stored webhook key and proxy. A body without `config` changes nothing. The webhook and metadata take effect at once. A new proxy applies the next time the session starts, and a running session is not restarted.

Request: `{"config": {...}}`, with the same fields as create. `name` in the body is ignored.

Response `200`: the session object.

| Status | When |
| --- | --- |
| `403` | A key that is not the worker key sent `hmac` or `proxy`. Nothing changes. |
| `404` | No session has this name. |
| `409` | An export of this session waits for a confirm or a rollback. Nothing changes. |
| `422` | The config is refused for a reason listed under create. Nothing changes. |

## DELETE /api/v1/sessions/{name}

Stops the session, logs it out and removes it. A logout that fails does not keep anything: the delete removes, in one write, the session row and everything of it in the store (Signal keys, outbox events, dead letters, send ledger rows, recent message ids, inbound file entries and their spool files, the export hold) and takes the name out of every scoped key's session list. A session created later under the same name starts with none of it, and no key reaches it until the key is given the name again. Deleting a name that does not exist also answers `200`.

Request: no body.

Response `200`, empty body.

| Status | When |
| --- | --- |
| `409` | An export of this session waits for a confirm or a rollback. |
| `502` | WhatsApp refused the stop. The session stays. |

## POST /api/v1/sessions/{name}/start

Starts the session. Starting a session that is already running changes nothing.

Request: no body.

Response `201`: the session object, `STARTING` unless it has moved on already.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `409` | An export of this session waits for a confirm or a rollback. |

## POST /api/v1/sessions/{name}/stop

Stops the session and keeps its keys. The stored status becomes `STOPPED`, so the session does not resume after a restart; a graceful shutdown of the worker, unlike this route, leaves `WORKING` in place. Stopping a stopped session changes nothing. The route and a graceful shutdown first cancel the session's loop and wait up to 5 seconds for it to end, and only then close the WhatsApp client, so the loop cannot start a client again behind the close.

Request: no body.

Response `201`: the session object with status `STOPPED`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `502` | WhatsApp refused the stop. |

## POST /api/v1/sessions/{name}/restart

Stops the session and starts it again.

Request: no body.

Response `201`: the session object, `STARTING`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `409` | An export of this session waits for a confirm or a rollback. The session is left stopped. |
| `502` | WhatsApp refused the stop. |

## POST /api/v1/sessions/{name}/logout

Unlinks the device and deletes the session's stored keys. A linked session that is running first asks WhatsApp to remove the device and keeps its keys until WhatsApp confirms. If it is reconnecting, it waits up to 10 seconds for the connection before it asks. A stopped session cannot ask, so it only deletes its keys and the phone keeps listing the device until you remove it there; start it before the logout to unlink the device too. A session that was running starts again and waits for a new QR scan. A stopped session stays stopped.

Request: no body.

Response `201`: the session object.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `409` | An export of this session waits for a confirm or a rollback. |
| `502` | The session could not reach WhatsApp within 10 seconds, WhatsApp did not confirm the unlink, or the worker could not delete the keys. The keys stay and a session that was running reconnects with them; call logout again. The cause is in the worker's log at `warn`. |

## GET /api/v1/sessions/{name}/capping

Reports the account's new-chat quota. FastWA does not track WhatsApp's quota yet, so it always reports no cap.

Request: no body.

Response `200`:

```json
{"cappingStatus": "NONE", "totalQuota": -1, "usedQuota": 0, "cycleStart": null, "cycleEnd": null, "mvStatus": null, "oteStatus": null}
```

| Status | When |
| --- | --- |
| `404` | No session has this name. |

## Moving a session to another worker

Moves one number between two FastWA workers without a new QR scan. The caller runs the steps under its own lock: export on the source, import on the target, start the target, repoint the link, then confirm on the source. The source never goes back online by itself while an export waits, so two workers never hold the same keys online. All four routes need the admin key and write an audit row.

The bundle holds the session's config, webhook and proxy secrets and every Signal key. It is sealed with a transfer key that the source worker makes from its random source for each export and returns once, next to the bundle. The caller passes it to the import. The caller does not choose it, so a weak key cannot be set. Keep the bundle and the key apart and discard both after the confirm. The two workers may use different master keys.

### POST /api/v1/sessions/{name}/export

Stops the session, marks it as exported and returns its sealed bundle with the key that opens it. An exported session cannot be started, restarted, logged out, updated or deleted, and it does not resume after a restart, until the export is confirmed or rolled back. Exporting again returns a fresh bundle sealed with a fresh key.

Request: no body. A body is ignored.

Response `200`:

```json
{"bundle": "<base64>", "transferKey": "<64 hex characters>"}
```

`transferKey` is shown only in this response.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `502` | WhatsApp refused the stop. |

### POST /api/v1/sessions/import

Creates the session from a bundle on the target, with status `STOPPED`. It does not start it; call `POST /api/v1/sessions/{name}/start` when the target should go online. The body may be up to 64 MiB, not `FASTWA_MAX_BODY_BYTES`.

Request:

```json
{"bundle": "<base64>", "transferKey": "<64 hex characters>"}
```

Response `201`: the session object.

| Status | When |
| --- | --- |
| `409` | A session with this name exists on the target. |
| `422` | `transferKey` is not the 64 hex characters that the export returned, the bundle is not base64, was damaged or was sealed with another key, or its webhook host is not allowed by `FASTWA_WEBHOOK_ALLOW` on the target. Nothing is stored. |
| `503` | The target is above its memory or disk limit, or is draining. |

### POST /api/v1/sessions/{name}/export/confirm

Call this after the target is online. Deletes the session and its keys from the source. It does not log the device out, because the target now holds the link.

Request: no body.

Response `200`: `{"name": "alpha"}`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `409` | No export waits for this session. |

### POST /api/v1/sessions/{name}/export/rollback

Call this when the move is abandoned. Lifts the hold and keeps the session and its keys on the source, stopped. Start it with `POST /api/v1/sessions/{name}/start`.

Once an export has returned its bundle, the bundle may have been imported on another worker, and rolling back would let the same Signal keys run on two workers. A rollback of such an export is an explicit override: delete the imported copy on the target first, then send `confirmNotImported: true`. Without it the call answers `409` and the hold stays. The override writes the audit action `session.export.rollback.override`; a rollback of an export that never returned its bundle writes `session.export.rollback`.

Request:

```json
{"confirmNotImported": true}
```

`confirmNotImported` defaults to `false`. Other fields are refused.

Response `200`: `{"name": "alpha"}`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `409` | No export waits for this session, or the bundle was returned and `confirmNotImported` is not `true`. |
| `422` | `confirmNotImported` is not a boolean, or another field is present. |

## Rules for every session route

- A duplicate name on create answers `409`.
- `name` is required on create.
- A session takes one webhook.
- Responses leave out the HMAC key and the proxy.
