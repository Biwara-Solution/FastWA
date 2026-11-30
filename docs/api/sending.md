# Sending

Send text, mark a chat as read, show typing, and look up what became of a send. The shapes follow WAHA's routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

Media sends have their own page, [media.md](media.md).

Every route here needs a session in status `WORKING`. A session that does not exist or is `STOPPED` answers `404`. A session in any other status answers `422`.

`sendSeen`, `startTyping` and `stopTyping` wait up to 10 seconds for a `STARTING` session to reach `WORKING`, as WAHA does, and answer `422` only if it does not. A session that is `FAILED` or `SCAN_QR_CODE` answers `422` at once, and one that is `STOPPED` answers `404` at once. Every call into WhatsApp has a deadline of its own: 30 seconds for a text, a read receipt, a typing change, an edit or a delete, and 120 seconds more for a media upload. A call that passes it ends as `unknown`, so the answer is `502` and a send made under an `Idempotency-Key` is recorded `unknown`. `sendText` and the media sends never wait: a session that is not `WORKING` answers at once, so a caller can queue the send and retry.

## Message ids

A message id in a response is WAHA's serialized form: `true_<chat>_<id>`, for example `true_628000000000@c.us_3EB0A1B2C3D4E5F60718`. `sendSeen` accepts this form or the bare id after the last `_`.

## Idempotency-Key

`POST /api/sendText` takes an optional `Idempotency-Key` header of 1 to 256 visible ASCII characters. Wavely sends `<channel_outbound id>:<attempt fence>`.

- The ledger keeps a key per API key and per session. The same `Idempotency-Key` sent with another API key, or for another session, is a different send.
- The first request with a key writes the key as `pending` with the message id, sends, then records `sent` or `failed`.
- The same key again, from the same API key and for the same session, sends nothing. It answers `201` with the same body when the first send succeeded, and with the same error when it was refused.
- A key still `pending` answers `409`. A key marked `unknown` also answers `409`; read it from the status route.
- Keys are deleted 7 days after they were written.
- Without the header a request is not recorded and is sent every time.
- Migration 0014 emptied the ledger when it added the API key and session columns. A send that was `pending` then is no longer settled at start.

A request that was in flight when the worker stopped leaves its key `pending`. At the next start the key becomes `unknown`, or is sent once more under the same id when `FASTWA_RESEND_PENDING` is `true`; see [configuration.md](../configuration.md).

## POST /api/sendText

Sends a text message.

Request:

```json
{"session": "alpha", "chatId": "628000000000@c.us", "text": "Your order is ready"}
```

Response `201`:

```json
{
  "id": "true_628000000000@c.us_3EB0A1B2C3D4E5F60718",
  "timestamp": 1795939200,
  "fromMe": true,
  "to": "628000000000@c.us",
  "source": "api",
  "hasMedia": false
}
```

| Status | When |
| --- | --- |
| `400` | `Idempotency-Key` is empty, longer than 256 characters or has a character that is not visible ASCII. |
| `404` | The session does not exist or is `STOPPED`. |
| `409` | The key is `pending` or `unknown`. |
| `422` | `session`, `chatId` or `text` is missing or not valid, `text` is empty, or the session is not `WORKING`. |
| `429` | The key sent more than its share to this session. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. A refusal puts `server returned error <code>` in `message`: `463` is the restriction on messaging new contacts and `475` is the message cap. Wavely finds both by that text. The key is recorded `failed` and the same key answers the same error. |

## POST /api/sendSeen

Marks messages as read.

Request: `messageIds` is optional and holds at most 100 ids.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "messageIds": ["false_628000000000@c.us_3EB0A1B2C3D4E5F60718"]}
```

Response `201`: `{}`. Without `messageIds` the messages the session received in this chat in the last 7 days are marked, newest 100 at most.

| Status | When |
| --- | --- |
| `400` | `messageIds` holds more than 100 ids. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `session` or `chatId` is missing or not valid, a message id is not valid, or the session is not `WORKING` after the wait. |
| `429` | The key sent more than its share to this session. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/startTyping and POST /api/stopTyping

Shows or clears the typing indicator in a chat.

Request:

```json
{"session": "alpha", "chatId": "628000000000@c.us"}
```

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `session` or `chatId` is missing or not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## GET /api/v2/sends/{key}

Reads the outcome of a send by its idempotency key. Wavely uses it to settle a send whose call timed out.

Request: no body. The lookup finds only sends made with the same API key. The worker reads the session from the ledger row, not from the request, and ignores a `session` query field.

Response `200`:

```json
{"status": "sent", "id": "true_628000000000@c.us_3EB0A1B2C3D4E5F60718"}
```

`status` is one of:

| Status | Meaning |
| --- | --- |
| `sent` | WhatsApp accepted the message. |
| `failed` | The message was not sent. `code` is WhatsApp's refusal code, or `0` when the session was not connected. |
| `unknown` | The worker stopped before it knew. The message may or may not have gone out. |
| `pending` | The send is in flight. |

`id` is the message id the send used, so acknowledgements can be matched to it.

| Status | When |
| --- | --- |
| `403` | A scoped key has no `messages:send` scope. |
| `404` | The API key made no send with this key, or it is older than 7 days, or the send was for a session the API key no longer holds. |
