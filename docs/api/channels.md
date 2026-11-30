# Channels and calls

List, read, create, follow and mute channels (newsletters), and reject an incoming call. The shapes follow WAHA. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a session in status `WORKING` and waits up to 10 seconds for a `STARTING` session. A session that does not exist or is `STOPPED` answers `404`; any other status answers `422`. A channel id ends in `@newsletter`. A scoped key reads channels with `channels:read` and changes them with `channels:write`; the scope covers every channel of the key's sessions. Rejecting a call needs `messages:send`.

WAHA's channel search, channel delete and message preview routes are not provided. See [unsupported.md](unsupported.md).

## Channel object

```json
{
  "id": "120363111111111111@newsletter",
  "name": "Promo",
  "description": "Weekly deals",
  "invite": "0029VaFake",
  "preview": null,
  "picture": null,
  "verified": false,
  "role": "OWNER",
  "subscribersCount": 42
}
```

`role` is `OWNER`, `ADMIN`, `SUBSCRIBER` or `GUEST`, or `null`.

## GET /api/{session}/channels

Lists the channels the session follows or owns.

Request: no body.

Response `200`: an array of channel objects.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/{session}/channels

Creates a channel.

Request: `description` is optional.

```json
{"name": "Promo", "description": "Weekly deals"}
```

Response `201`: the channel object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `name` is missing or empty, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## GET /api/{session}/channels/{id}

Reads one channel.

Request: no body.

Response `200`: the channel object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `id` does not end in `@newsletter`, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, for example for a channel that does not exist. |

## POST /api/{session}/channels/{id}/follow, /api/{session}/channels/{id}/unfollow, /api/{session}/channels/{id}/mute and /api/{session}/channels/{id}/unmute

Follows or unfollows a channel, or mutes or unmutes it.

Request: no body.

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `id` does not end in `@newsletter`, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/{session}/calls/reject

Rejects an incoming call.

Request: `from` is the caller and `id` is the call id. FastWA sends no call events yet, so the id comes from your own record of the call.

```json
{"from": "628000000000@c.us", "id": "ABCDEFGABCDEFGABCDEFGABCDEFG"}
```

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `from` or `id` is missing or not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |
