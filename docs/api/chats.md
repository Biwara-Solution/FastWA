# Chats and contact actions

Archive, mark and delete chats, read someone's about text, block a contact and save a name. The shapes follow WAHA. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a session in status `WORKING` and waits up to 10 seconds for a `STARTING` session. A session that does not exist or is `STOPPED` answers `404`; any other status answers `422`. A scoped key needs the chat in its `recipients`. Chat actions need `messages:send`, reads need `contacts:read`, and block, unblock and save need `contacts:write`.

WAHA's chat list, chat overview, single-message read and message pin routes are not provided: the worker does not keep the chat list or message bodies. See [unsupported.md](unsupported.md).

## POST /api/{session}/chats/{chat}/archive, /api/{session}/chats/{chat}/unarchive and /api/{session}/chats/{chat}/unread

Archives, unarchives or marks a chat unread.

Request: no body.

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/{session}/chats/{chat}/messages/read

Marks the messages the session received in the chat in the last 7 days as read, newest 100 at most, and marks the chat read on the linked phone.

Request: no body. The query fields `messages` and `days` are accepted and ignored.

Response `201`: `{"ids": []}`. `ids` is always empty: the worker does not report which messages it marked.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## DELETE /api/{session}/chats/{chat}

Deletes the chat from the account and its linked devices.

Request: no body.

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## DELETE /api/{session}/chats/{chat}/messages

Clears the messages of the chat and keeps the chat. Starred messages and downloaded media stay.

Request: no body.

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## GET /api/{session}/chats/{chat}/picture

Reads the URL of the chat's picture.

Request: no body.

Response `200`: `{"url": "https://..."}`. `url` is `null` when the chat has no picture or hides it.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the chat. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## GET /api/contacts/about

Reads a contact's about text.

Request: the query fields `contactId` and `session` are required.

Response `200`: `{"about": "Hey there"}`. `about` is `null` when the contact has none or hides it.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the contact. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `contactId` or `session` is missing or not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## POST /api/contacts/block and POST /api/contacts/unblock

Blocks or unblocks a contact.

Request:

```json
{"session": "alpha", "contactId": "628000000000@c.us"}
```

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the contact. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | A field is missing or not valid, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## PUT /api/{session}/contacts/{chat}

Saves a contact name on the account. The contact must be a phone number, not a LID or a group.

Request: `firstName` and `lastName` are optional; at least one is needed.

```json
{"firstName": "Siti", "lastName": "Aminah"}
```

Response `200`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or the contact. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | Both names are missing or empty, `chat` is not a chat id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, for example for a LID, or the connection failed. |
