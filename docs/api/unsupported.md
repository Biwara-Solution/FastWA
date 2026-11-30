# WAHA routes FastWA does not provide

FastWA follows WAHA's request and response shapes for the routes in the other pages of this folder. These WAHA routes do not exist. A request for one answers `404` with the same body as any unknown route.

The list is taken from WAHA 2026.10.1.

## Why a route is missing

| Reason | Meaning |
| --- | --- |
| Not stored | The worker keeps no chat list, contact list, label list or message bodies, so it cannot answer. |
| Library | The WhatsApp library has no call for it yet. |
| Not built | The library can do it and FastWA has not built the route yet. |
| Out of scope | FastWA is a headless gateway: no dashboard, no integrations, no debug tools. |

## Sending

| Route | Reason |
| --- | --- |
| `POST /api/sendPollVote` | Not stored: voting needs the poll secret of a message the worker did not keep. |
| `POST /api/forwardMessage` | Not stored: forwarding needs the message body. |
| `POST /api/sendSticker` | Not built. |
| `POST /api/sendList`, `POST /api/sendButtons`, `POST /api/send/buttons/reply` | Library: WhatsApp no longer shows these on most clients. |
| `POST /api/sendLinkPreview` | Use `POST /api/send/link-custom-preview`. |
| `GET /api/{session}/new-message-id` | Not built. |
| `GET /api/sendText`, `GET /api/messages`, `GET /api/checkNumberStatus`, `POST /api/reply` | Deprecated in WAHA. |

## Chats

| Route | Reason |
| --- | --- |
| `GET /api/{session}/chats`, `GET` and `POST /api/{session}/chats/overview` | Not stored. |
| `GET /api/{session}/chats/{chatId}/messages/{messageId}` | Not stored. |
| `POST /api/{session}/chats/{chatId}/messages/{messageId}/pin` and `/unpin` | Library. |

## Contacts

| Route | Reason |
| --- | --- |
| `GET /api/contacts/all`, `GET /api/contacts`, `GET /api/{session}/contacts/{id}` | Not stored. |
| `GET /api/{session}/lids`, `GET /api/{session}/lids/count` | Not stored. |

## Groups

| Route | Reason |
| --- | --- |
| `GET`, `PUT` and `DELETE /api/{session}/groups/{id}/picture` | Not built. |
| `GET` and `PUT /api/{session}/groups/{id}/settings/security/member-share-history-mode` | Not built. |
| `GET /api/{session}/groups/{id}/participants/v2/tags`, `.../tags/my`, `.../tags/{participantId}` and `PUT .../tags/my` | Not built. |

## Profile, status and labels

| Route | Reason |
| --- | --- |
| `GET /api/{session}/presence` | Not stored: presence is kept only for chats you subscribed to, read with `GET /api/{session}/presence/{chat}`. |
| `POST /api/{session}/status/text`, `/image`, `/voice`, `/video`, `/delete` and `GET /api/{session}/status/new-message-id` | Not built. |
| Every route under `/api/{session}/labels` | Not stored. |
| `POST /api/{session}/events` | Not built. |

## Channels

| Route | Reason |
| --- | --- |
| `DELETE /api/{session}/channels/{id}` | Library. |
| `GET /api/{session}/channels/{id}/messages/preview` | Not built. |
| `POST /api/{session}/channels/search/by-view` and `/by-text`, `GET /api/{session}/channels/search/views`, `/countries` and `/categories` | Library. |

## Media

| Route | Reason |
| --- | --- |
| `POST /api/{session}/media/convert/voice` and `/video` | Not built. |

## Sessions, pairing and keys

| Route | Reason |
| --- | --- |
| `GET /api/sessions/{session}/timelock` | Not built. |
| `POST /api/sessions/start`, `/stop` and `/logout` | Deprecated in WAHA. Use the routes under `/api/sessions/{name}`. |
| `GET /api/{session}/auth/passkey/challenge`, `POST /api/{session}/auth/passkey`, `GET /api/{session}/auth/passkey/confirmation`, `POST /api/{session}/auth/passkey/confirm` | Out of scope. |
| `GET /api/screenshot` | Out of scope. |
| `/api/keys` | Use `/api/v2/keys`; see [keys.md](keys.md). |

## Server, apps and tools

| Route | Reason |
| --- | --- |
| `GET /health` | Use `GET /healthz`; see [server.md](server.md). |
| `GET /api/server/environment`, `GET /api/server/status`, `POST /api/server/stop` | Out of scope. |
| `GET /api/server/debug/cpu`, `/heapsnapshot` and `/browser/trace/{session}` | Out of scope. |
| `GET /api/version` | Deprecated in WAHA. Use `GET /api/server/version`. |
| Every route under `/api/apps` | Out of scope. |
| `POST /mcp` | Out of scope: FastWA ships `fastwa-mcp`; see [mcp.md](../mcp.md). |

## Webhook events

FastWA sends `message`, `message.any`, `message.ack`, `message.edited`, `message.revoked`, `message.reaction`, `presence.update` and `session.status`; see [webhooks.md](webhooks.md). It does not send `message.ack.group`, `message.waiting`, `state.change`, `engine.event`, `group.join`, `group.leave`, `group.v2.join`, `group.v2.leave`, `group.v2.participants`, `group.v2.participants.join-request`, `group.v2.participants.tag`, `group.v2.update`, `poll.vote`, `poll.vote.failed`, `chat.archive`, `call.received`, `call.accepted`, `call.rejected`, `label.upsert`, `label.deleted`, `label.chat.added`, `label.chat.deleted`, `event.response`, `event.response.failed` or `private-note`.
