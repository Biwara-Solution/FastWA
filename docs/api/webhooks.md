# Webhooks

FastWA posts each WhatsApp event of a session to the webhook URL in that session's config, signed with HMAC-SHA512.

The webhook is set through `config.webhooks` on the session routes; see [sessions.md](sessions.md). FastWA is the sender here, so this page describes the request it sends, the answers it accepts and what it does for each status.

## Request

`POST` to the webhook URL, body is JSON.

| Header | Value |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-Webhook-Request-Id` | 32 hex characters, new on every attempt |
| `X-Webhook-Timestamp` | the attempt time in Unix milliseconds, equal to `sentAt` in the body |
| `X-Webhook-Hmac` | lower-case hex HMAC-SHA512 of the exact body bytes, keyed with `webhooks[0].hmac.key` |
| `X-Webhook-Hmac-Algorithm` | `sha512` |
| `X-Webhook-Hmac-Previous` | only while a webhook key rotation overlaps: the same HMAC-SHA512 keyed with the key that was replaced. See [keys.md](keys.md#rotation). |

The two `X-Webhook-Hmac` headers are left out when the session has no `hmac.key`. `X-Webhook-Timestamp` is the attempt time, not the event time, because each attempt is stamped again.

```json
{
  "id": "evt_5c1f0e8d2a7b49c3e6f10a8b2d",
  "timestamp": 1790000008000,
  "sentAt": 1790000009123,
  "event": "message",
  "session": "wv_alpha",
  "engine": "FASTWA",
  "metadata": {"link.id": "abc"},
  "me": {"id": "628000000002@c.us", "pushName": "Toko Contoh"},
  "payload": {
    "id": "false_628000000001@c.us_3EB0000000000001",
    "timestamp": 1790000008,
    "from": "628000000001@c.us",
    "to": "628000000002@c.us",
    "fromMe": false,
    "body": "Pesanan siap diambil jam 5",
    "hasMedia": false
  }
}
```

| Field | Meaning |
| --- | --- |
| `id` | `evt_` and 26 hex characters. The same inbound message always gets the same `id`, on every attempt and after a crash. |
| `timestamp` | When the event happened, in Unix milliseconds. For a message it is the message time. For an ack, a presence change and a status change it is the time FastWA saw it. It never changes between attempts. A `presence.update` event is a hint, not a record: it is queued with no chat, so it never holds a message back (it shares one ordered lane with `session.status`, so a stale presence event can delay a status change, tracked in [open-work.md](../open-work.md)), and a worker drops one that is still undelivered after 30 seconds. A `message.ack` has one event id for a message, a chat and a level, so a receipt seen twice is one event. |
| `sentAt` | When this attempt was made, in Unix milliseconds. Set and signed again on every attempt, so a receiver can check freshness on `sentAt` and keep `timestamp` as the event time. |
| `event` | One of the events below. |
| `session` | The session name. |
| `engine` | Always `FASTWA`. |
| `metadata` | `config.metadata` of the session. Left out when it is empty. |
| `me` | `{"id": "<number>@c.us", "pushName": "..."}`, the linked account. Present on every event queued while the session is `WORKING`, including its own `WORKING` status change. Left out otherwise. |
| `payload` | Depends on `event`. |

Message ids in payloads read `{fromMe}_{chat}_{id}`. On `message`, `message.any`, `message.edited`, `message.revoked` and `message.reaction`, `from` or `to` on the side that is the linked account carries the account's own id, the same as `me.id`. It is `null` only when the worker does not know the account yet, which is outside `WORKING`, and in `message.ack`, where `to` is always `null`.

## Events

| Event | When | Payload |
| --- | --- | --- |
| `message` | A message arrives from a contact. | `id`, `timestamp` in seconds, `from`, `to`, `fromMe` false, `body`, `hasMedia` |
| `message.any` | Every message, including ones sent from the phone. Those carry `fromMe` true and `source` `app`. | as `message` |
| `message.ack` | A message FastWA's account sent reaches a new state. | `id`, `from`, `to`, `participant`, `fromMe` true, `ack` 1 to 4, `ackName` `SERVER`, `DEVICE`, `READ` or `PLAYED` |
| `message.edited` | A contact edits a message. | as `message` with the new `body` and `editedMessageId` |
| `message.revoked` | A message is deleted for everyone. | `after` as `message` with an empty `body`, `before` null, `revokedMessageId` |
| `message.reaction` | A reaction is added or removed. | `id`, `timestamp`, `from`, `to`, `fromMe`, `reaction.text` (empty when removed), `reaction.messageId` |
| `presence.update` | A contact's presence changes. | `id`, `presences[]` with `participant`, `lastKnownPresence` (`offline`, `online`, `typing`, `recording`, `paused`) and `lastSeen` null |
| `message.ack.group` | A member receives or reads a message FastWA's account sent to a group. | as `message.ack`, with `from` the group and `participant` the member |
| `message.waiting` | A direct message arrived that the worker cannot read yet. | as `message` with an empty `body` |
| `group.v2.participants` | Members join, leave, or become admins or members again. | `type` (`join`, `leave`, `promote`, `demote`), `timestamp`, `group.id`, `participants[]` with `id` and `role` (`participant`, `admin`, `left`), `_data` |
| `group.v2.join` | The linked account is added to a group. | `timestamp`, `group.id`, `_data`. WAHA sends the whole group here; FastWA sends only the id, so read the group with `GET /api/{session}/groups/{chat}`. |
| `group.v2.leave` | The linked account leaves or is removed from a group. | `timestamp`, `group.id`, `_data` |
| `group.v2.update` | A group's subject, description or settings change. | `timestamp`, `group` with `id` and the changed field (`subject`, `description`, `membersCanSendMessages`, `membersCanAddNewMember` or `newMembersApprovalRequired`), `_data`. The admins-only edit setting is in `_data.infoAdminOnly`. |
| `call.received` | A call rings on the account. | `id`, `from`, `timestamp`, `isVideo`, `isGroup`, `_data` |
| `call.accepted` | Another linked device answers a call. | as `call.received`; `isVideo` and `isGroup` are false |
| `call.rejected` | Another linked device declines a call. | as `call.accepted` |
| `label.upsert` | A label is created or changed. | the label object of [directory.md](directory.md#label-object) |
| `label.deleted` | A label is deleted. | the label object |
| `label.chat.added` | A label is put on a chat. | `labelId`, `chatId`, `label` null |
| `label.chat.deleted` | A label is taken off a chat. | as `label.chat.added` |
| `chat.archive` | A chat is archived or unarchived. | `id`, `archived`, `timestamp` |
| `session.status` | The session changes status. | `name`, `status` (`STOPPED`, `STARTING`, `SCAN_QR_CODE`, `WORKING`, `FAILED`), `statuses[]` with the new status and its time, and `reason` when the status is `FAILED` (see the values in [sessions.md](sessions.md)) |

Direct chats produce every message event. A group chat produces `message` and `message.any` for a text message, as described below, plus `message.ack.group` and the `group.v2.*` events. A call produces the `call.*` events and an archive produces `chat.archive`. Channel, broadcast and status chats, and every other group event, are dropped before anything is stored. Events the session's `events` list does not name are dropped when they come up for delivery, and so is every event of a session with no webhook. An empty `events` list means every event in this table.

### Group messages

A text message in a group is queued as `message` (and `message.any`) with the same envelope as a direct message and these differences in `payload`:

```json
{
  "id": "false_120363000000000001@g.us_3EB0A1B2C3D4E5F60718",
  "timestamp": 1795939200,
  "from": "120363000000000001@g.us",
  "to": "628000000001@c.us",
  "fromMe": false,
  "participant": "202323578073217@lid",
  "body": "approve 1a2b3c4d",
  "hasMedia": false,
  "_data": {"notifyName": "Budi"}
}
```

`from` is the group id. `participant` is the sender: `<digits>@c.us` or `<id>@lid`, whichever WhatsApp used for that message. Map a LID to a number with `GET /api/{session}/lids/{id}`. `_data.notifyName` is the sender's WhatsApp name and is absent when WhatsApp sent none. A message sent from the linked account itself has `fromMe` true, only a `message.any` event, and, as for direct chats, `from` is the account and `to` is the group. A group message without text (media, reaction, edit, delete) produces no event. Events of one group are delivered in order, like the events of one direct chat. The signing headers are the same as for every event.

A `message` or `message.any` for a photo, video, voice note or document has `hasMedia` true. The worker queues the event, downloads and decrypts the file, and sends the event only once the download has ended. When that works, the payload carries `media`:

```json
"hasMedia": true,
"media": {
  "url": "http://worker-1:3000/api/files/6f1c0ab7d9e24c6e8b3a41f7c2d09e86",
  "mimetype": "image/jpeg",
  "filename": null
}
```

`url` is `FASTWA_BASE_URL`, `/api/files/` and a random 128-bit token; see [media.md](media.md). `filename` is the document's name and `null` for other kinds. When the download fails, takes longer than `FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS`, the file does not match the hashes in the message, or the spool is full, `hasMedia` stays true and `media` is `null`: no URL is ever given for a file that was not verified. A download that panics or is aborted releases its event the same way. If the store refuses the release, the worker tries again up to four times, 0.1 s, 0.2 s and 0.4 s apart, and then logs that it gave up. A sweep every 60 seconds releases any event still held after the timeout plus 60 seconds, so no event stays held. A worker that stops during a download releases the events it held at the next start, with `media` `null`: the file's keys are in memory only and never reach the store, so the download cannot be run again after a restart. A message with no media has no `media` field. The caption is the `body`.

## What FastWA does with each answer

| Answer | Result |
| --- | --- |
| `2xx` | Delivered. The row's body is blanked and only its ids and times stay for 7 days. |
| `429`, any `5xx`, a connection failure, or no answer in 10 seconds | Retried. |
| `1xx`, `3xx` | Retried. FastWA does not follow redirects. |
| any other `4xx` | Moved to the dead-letter table at once. See [Dead letters](#dead-letters). |

Retries come 1 second, 5 seconds, 30 seconds and 2 minutes after the failures before them, then every 5 minutes, each delay raised by a random 0 to 20 percent. An event still undelivered 24 hours after it was queued moves to the dead-letter table without another attempt.

## Order and limits

- Events of one chat are delivered one at a time in the order they were committed. A failing event holds back the later events of its chat until it is delivered or dead-lettered. Events of other chats go on.
- A message with media is queued in the place it arrived, but its event is held until the download ends or times out. Events of later messages in the same chat wait behind it, so a photo is never delivered after a text that came after it.
- At most 32 requests are in flight across the worker.
- Inbound media downloads run at most 8 at a time across the worker and at most 2 per session. A download waits for its place inside `FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS`, so a session's backlog of media is delivered with `media` null after that long and never holds another session's events.
- The sender reads a session's webhook settings once and keeps them for at most 5 seconds. Any change to the session, its webhook or its webhook key makes the next event read them again, so a rotation or a new url applies to the next event delivered after the change.
- Sessions are served round-robin, each behind a token bucket of 10 events, refilled at 10 per second, so one flooded session does not delay another.
- Events are stored sealed on disk, so they survive a restart. A message is acknowledged to WhatsApp only after its event is committed with the Signal state it came with.

## Dead letters

An event moves to the dead-letter table after a `4xx` other than `429`, or when it is still undelivered 24 hours after it was queued. It keeps its sealed body for 7 days from the move, then the worker deletes it with the compaction of delivered rows; a session that is deleted takes its dead letters with it. The worker stays ready (`/readyz` is unaffected), `fastwa_webhook_dead_total` counts the move and `fastwa_webhook_dead_letters` counts the rows held. The routes below need the admin key.

### GET /api/v2/webhooks/dead

Lists dead letters, oldest first. The list names each event; it never carries the body, the chat or the sender.

`lastStatus` is the HTTP status of the last attempt and `lastFailure` its kind (`status_4xx`, `status_5xx`, `status_429`, `timeout`, `connect`, `resolve_refused`, `bad_body`); both are `null` for an event that was dead-lettered by age without an answer. Request query: `session` limits the list to one session. `limit` is 1 to 1000, default 100.

Response `200`:

```json
[{"id": 14, "session": "alpha", "event": "message", "eventId": "evt_5c1f0e8d2a7b49c3e6f10a8b2d", "attempts": 6, "enqueuedAt": 1790000008000, "deadAt": 1790086408000, "lastStatus": 410, "lastFailure": "status_4xx"}]
```

| Status | When |
| --- | --- |
| `422` | `session` is not a valid session name, or `limit` is not a number from 1 to 1000. |

### POST /api/v2/webhooks/dead/replay

Puts dead letters back in the outbox. Each one gets zero attempts and a fresh 24-hour window, and keeps its place in its chat, so it is delivered before events queued after it. The webhook answer decides what happens next, as for any event. The call writes an audit row.

Request: send `{}` to replay everything, `{"session": "alpha"}` for one session, `{"ids": [14, 15]}` for chosen ids, or both to replay the ids of that session. Unknown fields are refused.

Response `200`:

```json
{"replayed": 2}
```

The worker replays in chunks of 1000, so a large backlog never holds its writer for the whole call. `replayed` counts the dead letters taken from the table. An id that is not held is skipped, so replaying twice is safe. A letter whose event already sits in the outbox is dropped from the table and not queued twice.

| Status | When |
| --- | --- |
| `400` | `ids` holds more than 1000 entries. |
| `422` | `session` is not a valid session name, `ids` is not a list of numbers, or another field is present. |

### POST /api/v2/webhooks/dead/discard

Deletes dead letters without delivering them: the way to empty the table for events nobody will replay. The call writes an audit row (`webhooks.dead.discard`) in the same commit.

Request: send `{}` to discard everything, `{"session": "alpha"}` for one session, `{"ids": [14, 15]}` for chosen ids, or both. At most 1000 ids. Unknown fields are refused.

Response `200`:

```json
{"discarded": 2}
```

| Status | When |
| --- | --- |
| `400` | `ids` holds more than 1000 entries. |
| `422` | `session` is not a valid session name, `ids` is not a list of numbers, or another field is present. |
