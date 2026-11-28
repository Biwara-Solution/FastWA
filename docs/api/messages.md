# Messages

Edit or delete a message you sent, and list the ids of recent messages in a chat. The shapes follow WAHA's routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

Edit and delete need a session in status `WORKING`: a session that does not exist or is `STOPPED` answers `404` at once. A `STARTING` session is waited for up to 10 seconds, as WAHA does, and answers `422` if it does not reach `WORKING`. Any other status answers `422` at once.

`{chat}` is a chat id such as `628000000000@c.us`; the `@` may be sent as `%40`. `{id}` is a message id in WAHA's serialized form `true_<chat>_<id>` or the bare id after the last `_`.

## PUT /api/{session}/chats/{chat}/messages/{id}

Replaces the text of a message you sent.

Request:

```json
{"text": "Your order is ready at counter 2"}
```

Response `200`: `{}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `text` is missing or empty, the chat or message id is not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the edit, or the connection failed. A refusal puts `server returned error <code>` in `message`. |

## DELETE /api/{session}/chats/{chat}/messages/{id}

Deletes a message you sent for everyone in the chat.

Request: no body.

Response `200`, empty body.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The chat or message id is not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the delete, or the connection failed. |

## GET /api/{session}/chats/{chat}/messages

Lists the ids and times of recent messages in a chat, newest first. FastWA keeps no message text, so every `body` is empty and `hasMedia` is always `false`. Ids and times are kept 7 days, then deleted.

Request query: `limit` is a whole number, default 10, at most 100. `downloadMedia` is accepted and ignored.

Response `200`:

```json
[
  {"id": "false_628000000000@c.us_3EB0A1B2C3D4E5F60718", "timestamp": 1795939260, "fromMe": false, "body": "", "hasMedia": false},
  {"id": "true_628000000000@c.us_3EB0F0E1D2C3B4A59687", "timestamp": 1795939200, "fromMe": true, "body": "", "hasMedia": false}
]
```

`timestamp` is Unix seconds. The list holds messages sent through `sendText` and messages the session received. The list is empty for a chat with none. Wavely reads the content of a message from its own store, and settles a send it is unsure of through `GET /api/v2/sends/{key}`; see [sending.md](sending.md).

| Status | When |
| --- | --- |
| `404` | The session does not exist. A stopped session answers `200`. |
| `422` | The chat id is not valid or `limit` is not a whole number. |
