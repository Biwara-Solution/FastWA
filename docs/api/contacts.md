# Contacts

Check a number, read a profile picture URL and resolve a LID. The shapes follow WAHA's contact routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a `WORKING` session. A session that does not exist or has another status answers `422`, as WAHA does.

## GET /api/contacts/check-exists

Tells whether a phone number has a WhatsApp account.

Request query: `phone` is 7 to 15 digits with the country code and no `+` or spaces. `session` is the session name.

Response `200` for a registered number:

```json
{"numberExists": true, "chatId": "628000000001@c.us"}
```

Response `200` for an unregistered number: `{"numberExists": false}`, with no `chatId`.

| Status | When |
| --- | --- |
| `422` | `phone` or `session` is missing, `phone` is not 7 to 15 digits, or the session does not exist or is not `WORKING`. |
| `502` | WhatsApp refused the lookup, or the session has no connection. |

## GET /api/contacts/profile-picture

Returns the URL of a contact's profile picture. The URL points at WhatsApp's CDN, and the caller downloads it.

Request query: `contactId` is a chat id such as `628000000001@c.us` or `202323578073217@lid`. `session` is the session name. `refresh` is accepted and ignored.

Response `200`:

```json
{"profilePictureURL": "https://pps.whatsapp.net/v/picture.jpg"}
```

`profilePictureURL` is `null` when the contact has no picture or its privacy settings hide it.

| Status | When |
| --- | --- |
| `422` | `contactId` or `session` is missing, `contactId` is not a chat id, or the session does not exist or is not `WORKING`. |
| `502` | WhatsApp refused the lookup, or the session has no connection. |

## GET /api/{session}/lids/{id}

Maps a LID to its phone chat id. `id` may be the bare number, as in `123123123`, or the full `123123123@lid`.

Request: no body.

Response `200`:

```json
{"lid": "123123123@lid", "pn": "628000000001@c.us"}
```

`pn` is `null` when the session does not know the phone for this LID.

| Status | When |
| --- | --- |
| `422` | `id` does not end with `@lid` after the suffix is added, or the session does not exist or is not `WORKING`. |
| `502` | WhatsApp refused the lookup, or the session has no connection. |
