# Media

Send images, video, voice notes and documents, and read the files that arrive. Every route needs `X-Api-Key`; see [keys.md](keys.md) for the errors every route can return.

Every send needs a session in status `WORKING`. A session that does not exist or is `STOPPED` answers `404`. A session in any other status answers `422`.

`chatId` of a send may be a group id such as `120363000000000001@g.us`; the media goes to the group.

A send takes an optional `Idempotency-Key` header with the same rules as `POST /api/v1/sendText`; see [sending.md](sending.md).

A key made through `/api/v1/keys` may send media only through its listed sessions and to its listed recipients, and each media send counts against its `dailySendCap`; a send outside them answers `403`, one over the cap `429`. The same key reads `GET /api/v1/files/{token}` with the `messages:read` scope, only for files that arrived on its sessions and in a chat of its recipients. See [keys.md](keys.md#scoped-keys).

## Limits

| Limit | Value | Setting |
| --- | --- | --- |
| Largest file | 25 MiB | `FASTWA_MAX_MEDIA_BYTES` |
| Spool disk | 2 GiB | `FASTWA_SPOOL_QUOTA_BYTES` |
| Media jobs at once | 4 running, 64 waiting | fixed |
| Upload speed | at least 64 KB/s after the first 10 seconds | fixed |
| Upload time | 5 minutes | fixed |
| Part headers | 8 KB per part | fixed |

A job counts toward the 68 from the moment its `json` part is read, and takes one of the 4 running places only after the file has arrived and is checked, so slow uploads never hold a running place. The session's share of 8 is taken before the job is counted.

The file is written to the spool encrypted, in 64 KB chunks, under a key made for that one request and kept in memory. The spool file is deleted when the request ends, whether the send worked or not.

## GET /api/v1/files/{token}

Reads a file that arrived in a message. The `media.url` of a `message` webhook points here; see [webhooks.md](webhooks.md).

Request: `GET /api/v1/files/6f1c0ab7d9e24c6e8b3a41f7c2d09e86`, with an optional `session` query parameter, for example `?session=alpha`.

Response `200` is the file, decrypted as it is read, with `Content-Type` set to the type WhatsApp gave it, `Content-Length`, `Content-Disposition: attachment` and `X-Content-Type-Options: nosniff`. The type comes from the sender and is not checked against the bytes; treat the file as untrusted.

The worker writes the message to its queue and acknowledges it to WhatsApp first, then downloads the file and checks it as it streams. The webhook for the message is sent only after the download has ended, whether it worked or not, so a slow download delays that chat's webhooks and never the acknowledgement. A worker that stops during a download releases the event at the next start with `media` null. The checks are: WhatsApp's HMAC over the encrypted bytes, then the SHA-256 of the decrypted bytes against the one in the message. A file that fails either check is deleted at once and gets no URL. A good file is kept encrypted in the spool until the webhook that carries its `url` is delivered, plus `FASTWA_FILES_LIFETIME` seconds (600 by default), and then deleted. The file never outlives 24 hours plus the lifetime from the moment it arrived: the 24 hours are the webhook retry window, so an event that is still being retried, or one that is dead-lettered, keeps a working `url` until then. A dead letter replayed after that finds its file gone. When a session subscribes to both `message` and `message.any`, the first delivery starts the clock, so the lifetime must be long enough for the second.

The worker stores each file's entry in its SQLite store: a keyed hash of the token, the session, a keyed hash of the chat, the spool file number, the file's key sealed under the data key, the type, the length and the expiry. The token itself is never stored. A restart keeps the spool files that a live entry names, deletes every other file in the spool, and counts the kept files against the spool quota at once, and serves them again once the store is unsealed. Files wait on disk for up to 24 hours, so size `FASTWA_SPOOL_QUOTA_BYTES` for a day of inbound media; a file that does not fit gets no URL.

| Status | When |
| --- | --- |
| `404` | The token does not exist or is malformed, the file's time is up, or `session` names a session other than the one that received the file. A key limited to some sessions or recipients gets `404` for a file that arrived on another session or in another chat. |

## POST /api/v1/send/media

Sends one file, streamed.

Request: `multipart/form-data` with exactly three parts, in this order, and nothing else:

1. `json`: the request.
2. `file`: the bytes, as sent. The part's own `Content-Type` and file name are ignored.
3. `digest`: the SHA-256 of the file as 64 hex characters, computed by the caller while it streams.

The `json` part:

```json
{
  "session": "alpha",
  "chatId": "628000000000@c.us",
  "kind": "image",
  "size": 183204,
  "caption": "Your receipt",
  "fileName": "receipt.jpg",
  "mimetype": "image/jpeg",
  "convert": false
}
```

| Field | Meaning |
| --- | --- |
| `session`, `chatId` | Required. |
| `kind` | Required. `image`, `video`, `voice` or `file`. |
| `size` | Required. The exact byte length of the file part. It is checked against the limit before the file is read. |
| `caption` | Optional. Ignored for `voice`. |
| `fileName` | Optional. Used for `file` only; any folder part is dropped. |
| `mimetype` | Optional. Used only for `file` when the bytes are a zip, an Office 97 document or plain text, which the bytes alone cannot tell apart. In every other case the type is read from the bytes. |
| `convert` | Optional, default `false`. Convert a `video` to MP4 even when it already is one. |

Unknown fields are refused. The worker reads the first bytes of the file and refuses a type that is not allowed for the kind:

| Kind | Allowed types |
| --- | --- |
| `image` | JPEG, PNG, WebP, GIF |
| `video` | MP4, QuickTime, 3GP, WebM, AVI |
| `voice` | Ogg, MP3, M4A, AAC, AMR, WAV |
| `file` | every type above, PDF, zip, Office 97 documents, RTF, plain text without a script header |

An Ogg `voice` goes out as `audio/ogg; codecs=opus`.

A `voice` and a `video` go out with their length in seconds, so WhatsApp shows it before the clip plays. The worker reads it from the container header and never decodes the file: from the last Ogg page of an Opus note, from the `mvhd` box of an MP4 or QuickTime file, or from the `Duration` element of a WebM. A file whose header has no length goes out without one. A voice note carries no waveform.

An `image` is sent with a JPEG thumbnail of at most 100 by 100 pixels, made in the worker. The size is read from the file header first, and an image above 40 megapixels (width times height) is refused without being decoded. An image the worker cannot decode is still sent, without a thumbnail. Other kinds get no thumbnail.

A `video` that is not MP4, or that has `convert` set, is converted before it is sent: H.264 video, AAC audio, even width and height, and the index at the front of the file. The conversion runs in a sandbox, on a tmpfs, one at a time, and gives up after 120 seconds; see [../security.md](../security.md#media). The sent file is always `video/mp4`.

Response `201` is the same as `POST /api/v1/sendText`, with `hasMedia` true:

```json
{
  "id": "true_628000000000@c.us_3EB0A1B2C3D4E5F60718",
  "timestamp": 1795939200,
  "fromMe": true,
  "to": "628000000000@c.us",
  "source": "api",
  "hasMedia": true
}
```

| Status | When |
| --- | --- |
| `400` | The request is not `multipart/form-data` with a boundary, a part is missing, out of order or extra, a part header is larger than 8 KB or is a nested multipart, the boundary text appears inside the file, the body ends inside a part, or `Idempotency-Key` is not valid. |
| `404` | The session does not exist or is `STOPPED`. |
| `408` | The upload fell below 64 KB/s after 10 seconds, stalled for 10 seconds, or ran past 5 minutes. |
| `409` | The key is `pending` or `unknown`. |
| `413` | `size` is above the limit, `Content-Length` is far above the limit, the `json` part is larger than 64 KB, or the file part is longer than `size`. |
| `422` | The `json` part does not fit the shape, the file is shorter than `size`, the digest does not match, the file is empty, its type is not allowed for the kind, a video cannot be converted (ffmpeg could not read it, or ran past its time or size limit), an image is above 40 megapixels, or the session is not `WORKING`. |
| `429` | 4 jobs are running and 64 are waiting, the session already holds 8 jobs, the key sent more than its share to this session, a video conversion is already running, or the key reached its daily send cap. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. |
| `503` | The spool is full, the worker is above its memory or disk limit, or a video conversion needs more memory than the container has free (320 MiB; see [Container size](../configuration.md#container-size)). |

## POST /api/v1/sendImage, /api/v1/sendVideo, /api/v1/sendVoice and /api/v1/sendFile

Send one file from a base64 string. The body is held in memory whole, up to about 1.4 times the file limit, so prefer `POST /api/v1/send/media` for anything large. The bytes are decoded into the same spool and checked the same way.

Request:

```json
{
  "session": "alpha",
  "chatId": "628000000000@c.us",
  "file": {"mimetype": "image/jpeg", "filename": "receipt.jpg", "data": "<base64>"},
  "caption": "Your receipt",
  "convert": false
}
```

| Field | Meaning |
| --- | --- |
| `file.data` | Required. Standard base64 of the file. |
| `file.mimetype` | Used as for `mimetype` above. |
| `file.filename` | Used by `/api/v1/sendFile` only. |
| `caption` | Optional. Ignored by `/api/v1/sendVoice`. |
| `convert` | Optional. Read by `/api/v1/sendVideo`, which converts the video as described under `POST /api/v1/send/media`. |

The fields `reply_to`, `mentions` and `asNote` are accepted and ignored. `file.url` is refused: the worker never fetches an address it is given.

Response `201` is the same as `POST /api/v1/send/media`.

| Status | When |
| --- | --- |
| `400` | The body is not valid JSON, or `Idempotency-Key` is not valid. |
| `404` | The session does not exist or is `STOPPED`. |
| `409` | The key is `pending` or `unknown`. |
| `413` | The decoded file is above the limit. |
| `422` | A field is missing or not valid, `file.data` is not base64, `file.url` is given, the file is empty, its type is not allowed for the route, a video cannot be converted, an image is above 40 megapixels, or the session is not `WORKING`. |
| `429` | 4 jobs are running and 64 are waiting, the session already holds 8 jobs, the key sent more than its share to this session, a video conversion is already running, or the key reached its daily send cap. `Retry-After` gives seconds. |
| `502` | WhatsApp refused the send, or the connection failed. A failure while staging or uploading the file is recorded `failed` with code `0`, because nothing reached the recipient. |
| `503` | The spool is full, the worker is above its memory or disk limit, or a video conversion needs more memory than the container has free (320 MiB; see [Container size](../configuration.md#container-size)). |
