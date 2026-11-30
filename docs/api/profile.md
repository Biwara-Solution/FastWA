# Profile and presence

Read the linked account and change its name, about text and picture, and set its own presence. The shapes follow WAHA. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

`GET /api/sessions/{name}/me` answers for a session in any status that knows its account. The other routes need a session in status `WORKING` and wait up to 10 seconds for a `STARTING` session. A session that does not exist or is `STOPPED` answers `404`; any other status answers `422`. A scoped key reads with `sessions:read`, changes the profile with `sessions:write` and sets presence with `messages:send`.

## GET /api/sessions/{name}/me

Reads the linked account.

Request: no body.

Response `200`:

```json
{"id": "628000000001@c.us", "pushName": "Toko Contoh"}
```

| Status | When |
| --- | --- |
| `404` | The session does not exist. |
| `422` | The session has no account yet, because it never reached `WORKING`. |

## GET /api/{session}/profile

Reads the account's name and picture.

Request: no body.

Response `200`: `picture` is a URL, or `null` when the account has none.

```json
{"id": "628000000001@c.us", "name": "Toko Contoh", "picture": null}
```

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## PUT /api/{session}/profile/name

Changes the name other people see.

Request:

```json
{"name": "Toko Baru"}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `name` is missing or empty, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## PUT /api/{session}/profile/status

Changes the about text. An empty `status` clears it.

Request:

```json
{"status": "Open 08:00 to 17:00"}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `status` is missing, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## PUT /api/{session}/profile/picture

Sets the profile picture.

Request: `file.data` is the image as base64, a JPEG of 1 byte to 5 MiB. `file.url` is refused: the worker never fetches an address it is given.

```json
{"file": {"mimetype": "image/jpeg", "data": "/9j/4AAQSkZJRg..."}}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `file.data` is missing or not base64, is empty or over 5 MiB, `file.url` is given, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the picture, or the connection failed. |

## DELETE /api/{session}/profile/picture

Removes the profile picture.

Request: no body.

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## POST /api/{session}/presence

Sets the account's own presence. `online` and `offline` apply to the account. `typing`, `recording` and `paused` apply to one chat and need `chatId`.

Request:

```json
{"presence": "typing", "chatId": "628000000000@c.us"}
```

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `presence` is not one of `online`, `offline`, `typing`, `recording` or `paused`, `chatId` is missing for a chat presence, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |
