# Presence

Subscribe to a contact's online and typing state and read the last state FastWA saw. The shapes follow WAHA's presence routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a `WORKING` session. A session that does not exist or has another status answers `422`, as WAHA does. `{chat}` is a chat id such as `628000000001@c.us`.

FastWA keeps the last state of each subscribed chat in memory. A restart of the session, a drop of its connection or a stop clears every subscription of that session, so a stale state is never served after a reconnect. The next read subscribes again.

FastWA remembers at most 1,000 subscribed chats per session. A subscription past that makes it forget the chat that was subscribed longest ago, so a read of the forgotten chat subscribes it again and shows no presence until an update arrives.

## POST /api/{session}/presence/{chat}/subscribe

Asks WhatsApp to send presence updates for the chat.

Request: no body.

Response `201`, empty body.

| Status | When |
| --- | --- |
| `422` | `{chat}` is not a chat id, or the session does not exist or is not `WORKING`. |
| `502` | WhatsApp refused the subscription, or the session has no connection. The chat is not remembered as subscribed. |

## GET /api/{session}/presence/{chat}

Returns the last presence seen for the chat. A chat that is not subscribed yet is subscribed first, as WAHA does, and answers with no presence until an update arrives.

Request: no body.

Response `200`:

```json
{
  "id": "628000000001@c.us",
  "presences": [
    {"participant": "628000000001@c.us", "lastKnownPresence": "online", "lastSeen": null}
  ]
}
```

`lastKnownPresence` is `offline`, `online`, `typing`, `recording` or `paused`. `presences` is empty until the first update. `lastSeen` is always `null`, because the update FastWA receives carries no last-seen time.

| Status | When |
| --- | --- |
| `422` | `{chat}` is not a chat id, or the session does not exist or is not `WORKING`. |
| `502` | The chat was not subscribed and WhatsApp refused the subscription, or the session has no connection. |
