# Sending

Send text, a location or contact cards, react to and star messages, mark a chat as read, show typing, and look up what became of a send. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

Media sends have their own page, [media.md](media.md).

Every route here needs a session in status `WORKING`. A session that does not exist or is `STOPPED` answers `404`. A session in any other status answers `422`.

`sendSeen`, `startTyping` and `stopTyping` wait up to 10 seconds for a `STARTING` session to reach `WORKING` and answer `422` only if it does not. A session that is `FAILED` or `SCAN_QR_CODE` answers `422` at once, and one that is `STOPPED` answers `404` at once. A text, a read receipt, a typing change, an edit and a delete each have a deadline of 30 seconds when they call WhatsApp, and a media upload 120 seconds more. A call that passes it ends as `unknown`, so the answer is `502` and a send made under an `Idempotency-Key` is recorded `unknown`. `sendText` and the media sends never wait: a session that is not `WORKING` answers at once, so a caller can queue the send and retry.

## Message ids

A message id in a response has the serialized form `true_<chat>_<id>`, for example `true_628000000000@c.us_3EB0A1B2C3D4E5F60718`. `sendSeen` accepts this form or the bare id after the last `_`.

## Idempotency-Key

`POST /api/v1/sendText` takes an optional `Idempotency-Key` header of 1 to 256 visible ASCII characters. Use one key per logical send, for example `<outbox row id>:<attempt>`.

- The ledger keeps a key per API key and per session. The same `Idempotency-Key` sent with another API key, or for another session, is a different send.
- The first request with a key writes the key as `pending` with the message id, sends, then records `sent` or `failed`.
- The same key again, from the same API key and for the same session, sends nothing. It answers `201` with the same body when the first send succeeded, and with the same error when it was refused.
- A key still `pending` answers `409`. A key marked `unknown` also answers `409`; read it from the status route.
- Keys are deleted 7 days after they were written.
- Without the header a request is not recorded and is sent every time.
- Migration 0014 emptied the ledger when it added the API key and session columns. A send that was `pending` then is no longer settled at start.

A request that was in flight when the worker stopped leaves its key `pending`. At the next start the key becomes `unknown`, or is sent once more under the same id when `FASTWA_RESEND_PENDING` is `true`; see [configuration.md](../configuration.md).

## POST /api/v1/sendText

Sends a text message. `chatId` is a contact (`628000000000@c.us`) or a group (`120363000000000001@g.us`). For a group, `to` in the response is the group id.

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
| `502` | WhatsApp refused the send, or the connection failed. A refusal puts `server returned error <code>` in `message`: `463` is the restriction on messaging new contacts and `475` is the message cap. The key is recorded `failed` and the same key answers the same error. |

### Replies and mentions

`sendText`, `sendLocation` and `sendContactVcard` take `reply_to`, the id of the message to quote. It is the serialized form `false_<chat>_<id>`, with `_<participant>` after it for a group message, or a bare id, which is taken as a message from the chat. `sendText` also takes `mentions`, a list of chat ids such as `628000000001@c.us`. Put `@628000000001` in `text` for the name to show highlighted. `null` and a missing field mean no quote and no mentions.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "text": "Noted", "reply_to": "false_628000000000@c.us_3EB0A1B2C3D4E5F60718", "mentions": ["628000000000@c.us"]}
```

A `reply_to` that is neither form, or a mention that is not a chat id, answers `422`. `linkPreview`, `linkPreviewHighQuality` and `id` are accepted and ignored.

## POST /api/v1/sendLocation

Sends a location pin.

Request: `title` and `reply_to` are optional. `latitude` is -90 to 90 and `longitude` is -180 to 180.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "latitude": -6.2, "longitude": 106.816666, "title": "Our shop"}
```

Response `201`: the same body as `sendText`, with the new message id. `Idempotency-Key` works as for `sendText`.

| Status | When |
| --- | --- |
| `400` | `Idempotency-Key` is not valid. |
| `404` | The session does not exist or is `STOPPED`. |
| `409` | The key is `pending` or `unknown`. |
| `422` | A field is missing or not valid, a coordinate is out of range, or the session is not `WORKING`. |
| `429` | The key sent more than its share to this session. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. |

## POST /api/v1/sendContactVcard

Sends one or more contact cards.

Request: each contact is either `{"vcard": "BEGIN:VCARD..."}`, sent as given, or `fullName` and `phoneNumber` with optional `organization` and `whatsappId`, from which the worker writes a vCard 3.0. Without `whatsappId` the digits of `phoneNumber` are used. `reply_to` is optional.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "contacts": [{"fullName": "Toko Contoh", "organization": "Toko Contoh", "phoneNumber": "+62 800 0000 0001", "whatsappId": "628000000001"}]}
```

Response `201`: the same body as `sendText`. One contact is sent as a single card, several as one message holding all of them.

| Status | When |
| --- | --- |
| `400` | `Idempotency-Key` is not valid. |
| `404` | The session does not exist or is `STOPPED`. |
| `409` | The key is `pending` or `unknown`. |
| `422` | `contacts` is empty, a contact has neither `vcard` nor `fullName` and `phoneNumber`, a field is not valid, or the session is not `WORKING`. |
| `429` | The key sent more than its share to this session. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. |

## POST /api/v1/sendPoll

Sends a poll.

Request: `poll.options` holds 2 to 12 strings. `multipleAnswers` true lets a voter choose several.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "poll": {"name": "Lunch?", "options": ["Soto", "Bakso"], "multipleAnswers": false}}
```

Response `201`: the same body as `sendText`. A poll send is not recorded in the idempotency ledger and ignores `Idempotency-Key`. Votes are not read: there is no `poll.vote` event and no `sendPollVote` route.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `poll.name` is empty, `poll.options` does not hold 2 to 12 strings, a field is missing, or the session is not `WORKING`. |
| `502` | WhatsApp refused the send, or the connection failed. |

## POST /api/v1/send/link-custom-preview

Sends text with a link preview you give.

Request: `reply_to` is optional. The worker does not fetch the page or an image.

```json
{"session": "alpha", "chatId": "628000000000@c.us", "text": "see https://example.com", "preview": {"url": "https://example.com", "title": "Example", "description": "A page"}}
```

Response `201`: the same body as `sendText`. `Idempotency-Key` works as for `sendText`.

| Status | When |
| --- | --- |
| `400` | `Idempotency-Key` is not valid. |
| `404` | The session does not exist or is `STOPPED`. |
| `409` | The key is `pending` or `unknown`. |
| `422` | `text` is empty, a field is missing or not valid, or the session is not `WORKING`. |
| `429` | The key sent more than its share to this session. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. |

## PUT /api/v1/reaction

Adds a reaction to a message, or removes it.

Request: `messageId` is the serialized id, which names the chat. An empty `reaction` removes the session's reaction.

```json
{"session": "alpha", "messageId": "false_628000000000@c.us_3EB0A1B2C3D4E5F60718", "reaction": "👍"}
```

Response `200`: `{}`. A scoped key needs the chat in `messageId` in its `recipients`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `messageId` is not a serialized id, a field is missing, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## PUT /api/v1/star

Stars or unstars a message.

Request:

```json
{"session": "alpha", "chatId": "628000000000@c.us", "messageId": "false_628000000000@c.us_3EB0A1B2C3D4E5F60718", "star": true}
```

Response `200`: `{}`. The worker reads the chat from `messageId`; a scoped key needs both `chatId` and that chat in its `recipients`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `messageId` is not a serialized id, a field is missing, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/v1/sendSeen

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

## POST /api/v1/startTyping and POST /api/v1/stopTyping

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

## GET /api/v1/sends/{key}

Reads the outcome of a send by its idempotency key. Use it to settle a send whose call timed out.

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
