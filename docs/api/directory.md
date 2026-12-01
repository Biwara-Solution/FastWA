# Chats, contacts and labels

Read the chat list, the contact list, LID pairs, presences and labels, and manage labels. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

The worker keeps a directory per session, filled from what the account sees: messages it receives or sends, and the sync WhatsApp sends to linked devices (archive, pin, read, contact names, push names and labels). It starts empty and fills as the account is used. Chat ids, contact ids, names and label names are encrypted at rest with the data key, and the directory is deleted with the session. Chats keep 90 days from their last message.

Read routes answer for a session in any status that exists and answer `404` for one that does not. Label writes need a session in status `WORKING` and wait up to 10 seconds for a `STARTING` session. A scoped key sees only the chats and contacts in its `recipients`.

The directory holds no message text, so `lastMessage` is always `null` and `picture` is always `null`.

## GET /api/v1/{session}/chats

Lists chats, pinned first, then newest first.

Request: no body. The query fields are `limit` (1 to 1000, default 100) and `offset`. `sortBy`, `sortOrder` and `merge` are accepted and ignored.

Response `200`:

```json
[
  {
    "id": "628000000000@c.us",
    "name": "Siti",
    "picture": null,
    "lastMessage": null,
    "_chat": {"id": "628000000000@c.us", "archived": false, "pinned": false, "unreadCount": 2, "conversationTimestamp": 1795939200}
  }
]
```

`name` is the saved name, else the push name, else the chat id.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |

## GET /api/v1/{session}/chats/overview and POST /api/v1/{session}/chats/overview

The same list, optionally narrowed to some chats.

Request: `GET` takes `limit`, `offset` and `ids`, a comma-separated list of chat ids. `POST` takes the same in a body.

```json
{"pagination": {"limit": 20, "offset": 0}, "filter": {"ids": ["628000000000@c.us"]}}
```

Response `200` for `GET` and `201` for `POST`: the array described above.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |
| `422` | The `POST` body is not valid JSON of this shape. |

## GET /api/v1/contacts/all

Lists the contacts the account knows.

Request: the query field `session` is required. `limit` (1 to 1000, default 100) and `offset` are optional.

Response `200`:

```json
[{"id": "628000000000@c.us", "number": "628000000000", "name": "Siti", "pushname": "Siti A", "isMe": false, "isGroup": false}]
```

`name` is the saved name and `pushname` the name the contact chose; either may be `null`. `number` is the phone number, taken from the paired number when `id` is a LID.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |
| `422` | `session` is missing. |

## GET /api/v1/contacts and GET /api/v1/{session}/contacts/{chat}

Reads one contact.

Request: `GET /api/v1/contacts` takes the query fields `contactId` and `session`. The second route takes both in the path.

Response `200`: one contact object, as above.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the contact. |
| `404` | The session does not exist, or the account knows no such contact. |
| `422` | `contactId` or `session` is missing or not valid. |

## GET /api/v1/{session}/lids

Lists the LIDs paired with a phone number.

Request: `limit` (1 to 1000, default 100) and `offset` are optional.

Response `200`: `[{"lid": "202323578073217@lid", "pn": "628000000000@c.us"}]`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |

## GET /api/v1/{session}/lids/count

Counts the LIDs paired with a phone number.

Request: no body.

Response `200`: `{"count": 1}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |

## GET /api/v1/{session}/presence

Lists the last presence of every chat you subscribed to with `POST /api/v1/{session}/presence/{chat}/subscribe` and that has reported one.

Request: no body.

Response `200`: `[{"id": "628000000000@c.us", "presences": [{"participant": "628000000000@c.us", "lastKnownPresence": "online", "lastSeen": null}]}]`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |

## Label object

```json
{"id": "1", "name": "VIP", "color": 3, "colorHex": "#dfaef0", "type": 0, "isActive": true}
```

`color` is an index from 0 to 19 into WhatsApp's label colors. Labels exist for WhatsApp Business accounts; on a personal account WhatsApp may refuse the change.

## GET /api/v1/{session}/labels

Lists the labels.

Request: no body.

Response `200`: an array of label objects.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist. |

## POST /api/v1/{session}/labels

Creates a label with the next free id.

Request: `color` (0 to 19) or `colorHex` (one of WhatsApp's 20 colors) is optional; the default is color 0.

```json
{"name": "VIP", "colorHex": "#dfaef0"}
```

Response `201`: the label object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `name` is missing or empty, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## PUT /api/v1/{session}/labels/{label} and DELETE /api/v1/{session}/labels/{label}

Renames or recolors a label, or deletes it. Deleting removes the label from every chat.

Request: `PUT` takes the same body as the create route. `DELETE` has no body.

Response `200`: `PUT` answers the label object and `DELETE` answers `{}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`, or the label does not exist. |
| `422` | `name` is missing or empty, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## GET /api/v1/{session}/labels/chats/{chat}

Lists the labels on a chat.

Request: no body.

Response `200`: an array of label objects.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the chat. |
| `404` | The session does not exist. |
| `422` | `chat` is not a chat id. |

## PUT /api/v1/{session}/labels/chats/{chat}

Sets the labels on a chat to exactly the list you send.

Request:

```json
{"labels": [{"id": "1"}, {"id": "3"}]}
```

Response `200`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | A label id does not exist, `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change, or the connection failed. |

## GET /api/v1/{session}/labels/{label}/chats

Lists the chats that carry a label.

Request: no body.

Response `200`: `[{"id": "628000000000@c.us"}]`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist, or the label does not exist. |
