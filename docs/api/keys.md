# API keys and unseal

Every route except `GET /ping`, `GET /healthz` and `GET /readyz` needs an API key in the `X-Api-Key` header. This page covers the key check, the limits that apply to every route, and the route that unseals a worker.

## Authenticating

Request header:

```
X-Api-Key: <key>
```

The worker key is the value of `FASTWA_API_KEY`. It is hashed with Argon2id into the store at every start. A request is compared in constant time against a keyed hash held in memory, so a check costs one HMAC. It is an admin key: it may call every route.

A key that fails the check gets `401`. A peer address with 10 failed checks in 60 seconds gets `429` with `Retry-After` until the minute ends, even when it then sends a right key.

A key that checked out is remembered for 30 seconds, so a request does not pay for a check. The memory holds a SHA-256 digest of the key, not its text. Revoking or rotating a key through the routes below forgets it at once. A key is not remembered while a rotation overlap runs on it, so each request pays for the check, one HMAC, until the overlap ends. A worker key changed by a restart starts from an empty memory.

## Scoped keys

`POST /api/v1/keys` makes a key that can do less than the worker key. A scoped key is `fwk_<16 hex>.<64 hex>`. Its secret is shown once, at creation and at rotation, and only an HMAC-SHA256 of the secret is stored.

A scoped key may call a route only when all of these hold:

- Its scopes include the scope the route needs.
- For a route that acts on one session, that session is in the key's `sessions` list or its name starts with the key's `sessionPrefix`. The session is read from the path, from the `session` query field and from the `session` field of the JSON body. If a request names more than one session, every one must be listed or match the prefix.
- For a request that names a chat in the path, in `chatId`, `phone` or `contactId` of the query or in `chatId` of the body, the part before `@` is in the key's `recipients` list, or the list holds `*`. For a group chat that part is the group id without `@g.us`. A number matches only chats on `c.us` or `s.whatsapp.net`: the same digits on `lid`, `newsletter` or `broadcast` need `*`. `GET /api/v1/contacts/check-exists` names its chat in `phone` and `GET /api/v1/contacts/profile-picture` in `contactId`.

A key's sessions are rows of their own, so a key cannot name a session that does not exist: `POST /api/v1/keys` answers `404` and creates nothing. Deleting a session removes its name from every key at once. An empty `sessions` list with no `sessionPrefix` reaches no session, and an empty `recipients` list reaches no chat. A key with a `sessionPrefix` reaches every session whose name starts with it, including sessions made after the key: `GET /api/v1/sessions` lists those and no others, and any other session answers `403`, the same as a session missing from a `sessions` list. A route that is not in the table below, and every `/api/v1/keys` route except `GET /api/v1/keys/self`, `POST /api/v1/sessions`, `POST /api/v1/unseal` and the webhook key route, answer only to the worker key: a scoped key gets `403`.

| Scope | Routes |
| --- | --- |
| `sessions:read` | `GET /api/v1/sessions` (lists only the key's sessions), `GET /api/v1/sessions/{name}`, `GET /api/v1/sessions/{name}/me`, `GET /api/v1/{session}/profile`, `GET /api/v1/sessions/{name}/capping` |
| `sessions:write` | `PUT` and `DELETE /api/v1/sessions/{name}`, `PUT /api/v1/{session}/profile/name`, `/profile/status` and `/profile/picture`, `DELETE /api/v1/{session}/profile/picture`, `POST /api/v1/sessions/{name}/start`, `/stop`, `/restart`, `/logout`, `GET /api/v1/{session}/auth/qr`, `POST /api/v1/{session}/auth/request-code` |
| `messages:send` | `POST /api/v1/sendText`, `/sendLocation`, `/sendContactVcard`, `/sendPoll`, `/send/link-custom-preview`, `/sendSeen`, `/startTyping`, `/stopTyping`, `/sendImage`, `/sendVideo`, `/sendVoice`, `/sendFile`, `POST /api/v1/send/media`, `PUT` and `DELETE /api/v1/{session}/chats/{chat}/messages/{id}`, `PUT /api/v1/reaction`, `PUT /api/v1/star`, `POST /api/v1/{session}/status/text` and `/status/delete`, `GET /api/v1/{session}/status/new-message-id` and `/new-message-id`, `POST /api/v1/{session}/calls/reject`, `POST /api/v1/{session}/chats/{chat}/archive`, `/unarchive`, `/unread` and `/messages/read`, `DELETE /api/v1/{session}/chats/{chat}` and `/messages`, `POST /api/v1/{session}/presence`, `GET /api/v1/sends/{key}` |
| `messages:read` | `GET /api/v1/{session}/chats`, `GET` and `POST /api/v1/{session}/chats/overview`, `GET /api/v1/{session}/chats/{chat}/messages`, `GET /api/v1/files/{token}` |
| `channels:read` | `GET /api/v1/{session}/channels` and `GET /api/v1/{session}/channels/{id}`. The scope covers every channel of the key's sessions. |
| `channels:write` | `POST /api/v1/{session}/channels` and `POST /api/v1/{session}/channels/{id}/follow`, `/unfollow`, `/mute` and `/unmute`. |
| `labels:read` | `GET /api/v1/{session}/labels`, `GET /api/v1/{session}/labels/chats/{chat}` and `GET /api/v1/{session}/labels/{label}/chats`. |
| `labels:write` | `POST /api/v1/{session}/labels`, `PUT` and `DELETE /api/v1/{session}/labels/{label}` and `PUT /api/v1/{session}/labels/chats/{chat}`. |
| `groups:read` | `GET /api/v1/{session}/groups`, `GET /api/v1/{session}/groups/count`, `POST /api/v1/{session}/groups/refresh`, `GET /api/v1/{session}/groups/join-info`, `GET /api/v1/{session}/groups/{chat}` and its `picture`, `participants`, `participants/join-requests`, `invite-code` and `settings/security/*` reads. See [groups-admin.md](groups-admin.md). A route that names a group needs it in `recipients`. |
| `groups:write` | `POST /api/v1/{session}/groups`, `POST /api/v1/{session}/groups/join`, `DELETE /api/v1/{session}/groups/{chat}`, `DELETE /api/v1/{session}/groups/{chat}/picture`, and the `POST` and `PUT` routes under `/api/v1/{session}/groups/{chat}`. A route that names a group needs it in `recipients`. |
| `contacts:write` | `POST /api/v1/contacts/block`, `POST /api/v1/contacts/unblock`, `PUT /api/v1/{session}/contacts/{chat}`. |
| `contacts:read` | `GET /api/v1/contacts/check-exists`, `GET /api/v1/contacts/profile-picture`, `GET /api/v1/contacts/about`, `GET /api/v1/contacts/all`, `GET /api/v1/contacts`, `GET /api/v1/{session}/contacts/{chat}`, `GET /api/v1/{session}/lids` and `/lids/count`, `GET /api/v1/{session}/chats/{chat}/picture`, `GET /api/v1/{session}/lids/{id}`, `GET /api/v1/{session}/lids/pn/{phone}`, `GET /api/v1/{session}/groups/{chat}/participants/v2` |
| `presence:read` | `GET /api/v1/{session}/presence`, `POST /api/v1/{session}/presence/{chat}/subscribe`, `GET /api/v1/{session}/presence/{chat}` |
| `server:read` | `GET /api/v1/server/version`, `GET /api/v1/server/load` |
| `backup:export` | `GET /api/v1/backup`. Reads every session, so the session list does not limit it. |
| any valid key | `GET /api/v1/keys/self` |

`GET /api/v1/sends/{key}` is a read of a send, and a send is what `messages:send` makes, so the scope is `messages:send`. The ledger keeps the id of the API key and the session of every send. The lookup finds only a send made with the caller.s own key, and a key whose sessions no longer include the stored session gets `404`, the same answer as for a key that does not exist. A `session` query field is ignored.

The session-move routes (`POST /api/v1/sessions/{name}/export`, `/export/confirm` and `/export/rollback`, and `POST /api/v1/sessions/import`) have no row on purpose. Moving a session's Signal keys is a worker-level operation: whoever holds them can act as the account, so only the worker key may start, confirm or undo a move, and a scoped key gets `403` on all of them whatever its scopes.

The media sends read the session and chat from a body that can be large, so they check the key after the body is parsed, in the handler. They answer `403` for the same reasons as the other routes. `GET /api/v1/files/{token}` reads the session and the chat from the file: a key whose sessions do not include the one that received the file, or whose recipients do not include the chat it arrived in, gets `404`, the same answer as for a token that does not exist. The worker keeps only a keyed hash of the chat, and compares it with the hash of each recipient of the key.

### Daily send cap

A key with `dailySendCap` may start that many sends per UTC day: `POST /api/v1/sendText`, `/sendImage`, `/sendVideo`, `/sendVoice`, `/sendFile` and `POST /api/v1/send/media`. The count is taken before the message is sent, so a send that WhatsApp refuses still uses one. The next call answers `429` with `Retry-After` set to the seconds until the day ends. `sendSeen`, typing and edits do not count. A key without a cap is not limited.

## Rotation

Rotation replaces a secret and keeps the old one working for an overlap, so a caller can switch without a gap. Only one old secret is kept: rotating again during an overlap ends the earlier one. An overlap ends at the first whole second after `overlapSeconds` has passed, and may last up to one second less than asked.

- A scoped key rotates through `POST /api/v1/keys/{id}/rotate`. The id stays the same and FastWA makes the new secret.
- The worker key rotates through the same route with the id `admin`. The caller supplies the new key, because the caller holds the key it sealed. The rotation lasts until the worker restarts: a start replaces the stored key with `FASTWA_API_KEY` and ends any overlap, so set the new value in `FASTWA_API_KEY` before the next start.
- A session's webhook key rotates through `POST /api/v1/sessions/{name}/webhook-key/rotate`. During the overlap each delivery carries `X-Webhook-Hmac` signed with the new key and `X-Webhook-Hmac-Previous` signed with the old one, so a receiver that holds either key can verify it.

## POST /api/v1/keys

Makes a scoped key. Needs the worker key.

Request:

```json
{
  "scopes": ["sessions:read", "messages:send"],
  "sessions": ["alpha"],
  "recipients": ["628000000001"],
  "dailySendCap": 50,
  "sessionPrefix": null
}
```

`scopes` is required and takes the scopes in the table above. `sessions` and `recipients` default to empty. `recipients` entries are phone numbers of 7 to 15 digits, group ids without `@g.us` (16 or more digits, or `<number>-<digits>` for an old group), or `*` for every chat. `dailySendCap` is optional. `sessionPrefix` is optional and replaces a `sessions` list: it is 2 to 40 characters of lowercase letters, digits and dashes, and ends with a dash, such as `shop-`. A key takes a non-empty `sessions` list or a `sessionPrefix`, not both. Unknown fields are refused.

Response `201`:

```json
{
  "id": "0f3a9c51d27be648",
  "key": "fwk_0f3a9c51d27be648.<64 hex>",
  "scopes": ["sessions:read", "messages:send"],
  "sessions": ["alpha"],
  "recipients": ["628000000001"],
  "dailySendCap": 50,
  "sessionPrefix": null,
  "previousKeyValidUntil": null
}
```

| Status | When |
| --- | --- |
| `403` | The caller is not the worker key. |
| `422` | `scopes` is empty or names an unknown scope (the admin scope `*` cannot be requested), a session name or recipient is invalid, `dailySendCap` is 0, `sessionPrefix` does not fit the rule above, `sessions` is not empty and `sessionPrefix` is set, or a field is unknown. |

## GET /api/v1/keys/self

Tells the caller what its own key may do, so a client need not keep a copy of the scopes. Any valid key may call it, whatever its scopes. It never returns the secret.

Request: no body.

Response `200` for a scoped key:

```json
{
  "id": "0f3a9c51d27be648",
  "scopes": ["sessions:read", "messages:send"],
  "sessions": ["alpha"],
  "recipients": ["628000000001"],
  "dailySendCap": 50,
  "sessionPrefix": null,
  "previousKeyValidUntil": null,
  "sentToday": 3
}
```

`dailySendCap` is `null` for a key without a cap, and `sessionPrefix` for a key without a prefix. `sentToday` counts the sends the key started in the current UTC day, the number the cap is checked against. `previousKeyValidUntil` is a Unix time in seconds while a rotation overlap runs, and `null` otherwise.

Response `200` for the worker key: `{"admin": true}`.

| Status | When |
| --- | --- |
| `401` | `X-Api-Key` is missing or does not match a key. |
| `429` | The key used more requests than its rate allows. |

## GET /api/v1/keys

Lists every key, including the worker key under the id `admin`, without secrets. Each entry has the fields of the create response except `key`. `previousKeyValidUntil` is a Unix time in seconds while an overlap runs, and `null` otherwise.

Request: no body.

Response `200`: an array.

| Status | When |
| --- | --- |
| `403` | The caller is not the worker key. |

## POST /api/v1/keys/{id}/rotate

Request:

```json
{"overlapSeconds": 300}
```

`overlapSeconds` defaults to 0, which ends the old secret at once, and is at most 604800. For the id `admin` the body also needs `"key"`, 32 to 256 ASCII characters. For any other id `key` must be absent.

Response `200` for a scoped key: `{"id": "...", "overlapSeconds": 300, "key": "fwk_...."}`. For `admin` the response has no `key`.

| Status | When |
| --- | --- |
| `403` | The caller is not the worker key. |
| `404` | No key has this id. |
| `422` | `overlapSeconds` is above 604800, `admin` has no valid `key`, another id has a `key`, or a field is unknown. |

## DELETE /api/v1/keys/{id}

Revokes a key. The key stops working at once, even if it was used a moment ago.

Request: no body.

Response `204`, empty body.

| Status | When |
| --- | --- |
| `403` | The caller is not the worker key. |
| `404` | No key has this id. |
| `422` | The id is `admin`. Rotate the worker key, or change `FASTWA_API_KEY` and restart. |

## POST /api/v1/sessions/{name}/webhook-key/rotate

Replaces the session's webhook HMAC key. Needs the worker key.

Request: `{"key": "<new key>", "overlapSeconds": 300}`. `key` is 1 to 256 characters. `overlapSeconds` defaults to 0 and is at most 604800.

Response `200`: `{"overlapSeconds": 300}`.

| Status | When |
| --- | --- |
| `403` | The caller is not the worker key. |
| `404` | No session has this name. |
| `422` | `key` is missing or out of range, or `overlapSeconds` is above 604800. |
| `503` | The store is sealed. |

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
| `403` | The key is a scoped key and the route, session or chat is outside its scopes, sessions or recipients. |
| `404` | The path is not a route, for example a path outside `/api/v1`. |
| `413` | The body is larger than `FASTWA_MAX_BODY_BYTES`. |
| `422` | The body is JSON but does not fit the route's shape. |
| `429` | The key used more requests than its rate allows, or reached its daily send cap. `Retry-After` gives whole seconds. |
| `503` | The store is sealed and the route is not `POST /api/v1/unseal`. |

## POST /api/v1/unseal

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

A successful call starts every stored session whose status is `WORKING` or `STARTING`, the same way a worker that boots with `FASTWA_MASTER_KEY` does. Sessions already running are left alone. A session whose status is `SCAN_QR_CODE` is marked `STOPPED`, because its QR code has expired.

When `FASTWA_RESEND_PENDING` is `true` and the worker started sealed, the first successful call also settles every send that was still `pending`: it sends the text once more under its own message id, as a worker that boots unsealed does at start. A worker that started sealed cannot read the sealed text of a pending send before this call. Repeating the call does not settle them again.

| Status | When |
| --- | --- |
| `403` | The master key does not open this store. The store stays as it was. |
| `422` | `masterKey` is missing, is not 64 hex characters, or another field is present. |
| `500` | The store holds sealed rows but no wrapped data key. The store stays as it was and no key is minted. |

## GET /api/v1/backup

Streams a consistent snapshot of the worker's SQLite store, made with SQLite's online backup, while the worker keeps running. Needs the admin key or a key with the scope `backup:export`. Every call that passes the key check writes one audit row with the key id and the action `backup.export`.

Request: no body.

Response `200`: the database file, `Content-Type: application/vnd.sqlite3`. Secrets inside it are encrypted under the worker's data key, which is wrapped by `FASTWA_MASTER_KEY`. Load it with `fastwa restore`; see [operations.md](../operations.md#restore-from-a-backup).

| Status | When |
| --- | --- |
| `401` | `X-Api-Key` is missing or unknown. |
| `403` | The key is neither the admin key nor a key with `backup:export`. |
| `429` | Another backup is still streaming. One snapshot at a time is staged on the data volume. `Retry-After` gives seconds. |
| `503` | The store is sealed. |
| `500` | The snapshot could not be written, for example because the disk is full. |

## POST /api/v1/master-key/rotate

Replaces the worker's master key without downtime. The master key wraps the data key that seals the session keys, the outbox, the webhook HMAC keys and the proxy credentials, so a rotation rewraps that one data key and leaves every sealed row as it is. Needs the admin key. The change and its audit row (`master_key.rotate`) commit together.

Request:

```json
{"masterKey": "<current, 64 hex characters>", "newMasterKey": "<new, 64 hex characters>"}
```

Unknown fields are refused. The current key is checked against the store first.

Response `200`:

```json
{"rotated": true}
```

After it, the worker still runs on the key it was started with. Change `FASTWA_MASTER_KEY` (or its file) and the key Wavely sends to `POST /api/v1/unseal` before the next restart, and take a backup, because older backups open only with the old key.

| Status | When |
| --- | --- |
| `403` | `masterKey` does not open this store. Nothing changes. |
| `422` | A key is missing or is not 64 hex characters, or another field is present. |
| `503` | The store is sealed. |
