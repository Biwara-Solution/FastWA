# Sessions

Create, read, change, start, stop and delete WhatsApp sessions. The shapes follow WAHA's session routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

A session name is 1 to 54 characters from `a-z`, `A-Z`, `0-9`, `-` and `_`.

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

`status` is one of `STOPPED`, `STARTING`, `SCAN_QR_CODE`, `WORKING` and `FAILED`. The HMAC key and the proxy are stored encrypted and never returned. `me` is the linked account: `id` is its number as `<number>@c.us` and `pushName` is its WhatsApp display name, which is empty when the account has none. It is present while `status` is `WORKING` and left out in every other status. It is not stored: after a restart it returns when the session connects again.

## Session config

| Field | Meaning |
| --- | --- |
| `metadata` | Text keys and text values, copied into every webhook. |
| `webhooks` | At most one entry. `url` is required. `events` may hold `message`, `message.any`, `message.ack`, `message.edited`, `message.revoked`, `message.reaction`, `presence.update` and `session.status`. `hmac.key` signs the body. `retries.policy` is `linear`, `exponential` or `constant`. |
| `proxy` | `server` is required: `host:port`, optionally behind `socks5://`, `socks5h://` or `http://`. A bare `host:port` is an HTTP CONNECT proxy. `username` and `password` are optional. A session with a proxy never connects directly: if the proxy cannot be reached the session goes to `FAILED` with reason `proxy_unreachable` and retries through the proxy only. |

The webhook `url` must match `FASTWA_WEBHOOK_ALLOW`; see [configuration.md](../configuration.md#webhook-allowlist).

## POST /api/sessions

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
| `503` | The worker is at 80% of its memory limit or 85% of its disk, or it is draining. Place the session on another worker. See [GET /api/v2/server/load](server.md#get-apiv2serverload). |
| `422` | `name` is missing or not valid, the webhook host is not allowed, there is more than one webhook, an event or retry policy is unknown, `proxy.server` is empty or is not `host:port` with a supported scheme, or a field has the wrong type. |

## GET /api/sessions

Lists sessions, ordered by name. Without `all=true` it leaves out `STOPPED` sessions.

Query: `all` is `true` or `false`.

Response `200`: an array of session objects.

| Status | When |
| --- | --- |
| `422` | `all` is neither `true` nor `false`. |

## GET /api/sessions/{name}

Response `200`: the session object.

| Status | When |
| --- | --- |
| `404` | No session has this name. |

## PUT /api/sessions/{name}

Replaces the config. A body without `config` changes nothing. The webhook and metadata take effect at once. A new proxy applies the next time the session starts, and a running session is not restarted.

Request: `{"config": {...}}`, with the same fields as create. `name` in the body is ignored.

Response `200`: the session object.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `422` | The config is refused for a reason listed under create. Nothing changes. |

## DELETE /api/sessions/{name}

Stops the session, logs it out and removes it. Deleting a name that does not exist also answers `200`.

Response `200`, empty body.

| Status | When |
| --- | --- |
| `502` | WhatsApp refused the stop. The session stays. |

## POST /api/sessions/{name}/start

Starts the session. Starting a session that is already running changes nothing.

Response `201`: the session object, `STARTING` unless it has moved on already.

| Status | When |
| --- | --- |
| `404` | No session has this name. |

## POST /api/sessions/{name}/stop

Stops the session and keeps its keys. Stopping a stopped session changes nothing.

Response `201`: the session object with status `STOPPED`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `502` | WhatsApp refused the stop. |

## POST /api/sessions/{name}/restart

Stops the session and starts it again.

Response `201`: the session object, `STARTING`.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `502` | WhatsApp refused the stop. |

## POST /api/sessions/{name}/logout

Unlinks the device. A session that was running starts again and waits for a new QR scan. A stopped session stays stopped.

Response `201`: the session object.

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `502` | WhatsApp refused the stop or the logout. |

## GET /api/sessions/{name}/capping

Reports the account's new-chat quota. FastWA does not track WhatsApp's quota yet, so it always reports no cap.

Response `200`:

```json
{"cappingStatus": "NONE", "totalQuota": -1, "usedQuota": 0, "cycleStart": null, "cycleEnd": null, "mvStatus": null, "oteStatus": null}
```

| Status | When |
| --- | --- |
| `404` | No session has this name. |

## Where FastWA differs from WAHA

- A duplicate name on create answers `409`. WAHA answers `422`.
- `name` is required on create. WAHA invents one when it is missing.
- A session takes one webhook. Wavely sends one.
- Responses leave out the HMAC key and the proxy.
