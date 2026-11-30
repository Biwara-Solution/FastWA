# Status and message ids

Post and delete a text status, and get a new message id. The shapes follow WAHA. Every route needs `X-Api-Key` and `messages:send`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a session in status `WORKING` and waits up to 10 seconds for a `STARTING` session. A session that does not exist or is `STOPPED` answers `404`; any other status answers `422`.

WAHA's image, voice and video status routes are not provided; see [unsupported.md](unsupported.md).

## POST /api/{session}/status/text

Posts a text status to a list of contacts.

Request: `backgroundColor` is `#` and six hex digits. `contacts` is optional; without it the status goes to the contacts the worker knows (see [directory.md](directory.md)). A scoped key must hold every contact in its `recipients`, and without `contacts` the status goes only to the contacts it holds. `font`, `id`, `linkPreview` and `linkPreviewHighQuality` are accepted and ignored.

```json
{"text": "Open until 5 pm", "backgroundColor": "#38b42f", "contacts": ["628000000000@c.us"]}
```

Response `201`: `{"id": "3EB0A1B2C3D4E5F60718"}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or a contact. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `text` is empty, `backgroundColor` is not valid, there is no contact to send to, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the status, or the connection failed. |

## POST /api/{session}/status/delete

Deletes a status you posted.

Request: `id` is the id the post answered. `contacts` is optional and works as for the post; give the same list the status went to.

```json
{"id": "3EB0A1B2C3D4E5F60718", "contacts": ["628000000000@c.us"]}
```

Response `201`: `{}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session or a contact. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `id` is not a message id, there is no contact to send to, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## GET /api/{session}/status/new-message-id and GET /api/{session}/new-message-id

Makes a message id the session accepts.

Request: no body.

Response `200`: `{"id": "3EB0A1B2C3D4E5F60718"}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the session. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
