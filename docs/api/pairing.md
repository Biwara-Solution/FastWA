# Pairing

Link a WhatsApp account to a session with a QR code or a pair code. The shapes follow WAHA's auth routes, as far as Wavely uses them. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Both routes only work while the session is `SCAN_QR_CODE`. Every response, errors included, carries `Cache-Control: no-store`. A QR value and a pair code are never written to a log.

## GET /api/{session}/auth/qr

Returns the current QR code of a session that waits for a scan. WhatsApp replaces the code about every 20 seconds, so ask again when the phone cannot read it. A code older than 60 seconds is not served.

Request query: `format` is `image` (default) or `raw`.

The reply depends on `format` and the `Accept` header:

| Request | Response `200` |
| --- | --- |
| `Accept: application/json` | `{"mimetype": "image/png", "data": "<base64 PNG>"}` |
| any other `Accept` | the PNG bytes, `Content-Type: image/png` |
| `format=raw` | `{"value": "<QR text>"}`, for a client that draws its own image |

| Status | When |
| --- | --- |
| `422` | `format` is not `image` or `raw`. The session does not exist, is not `SCAN_QR_CODE`, or has no QR code younger than 60 seconds. |

## POST /api/{session}/auth/request-code

Asks WhatsApp for an 8-character code that the user types on the phone under Linked devices, Link with phone number instead.

Request:

```json
{"phoneNumber": "628000000000"}
```

`phoneNumber` is 7 to 15 digits with the country code and no `+` or spaces. `method` is accepted and ignored.

Response `201`:

```json
{"code": "ABCD-EFGH"}
```

| Status | When |
| --- | --- |
| `404` | No session has this name. |
| `422` | `phoneNumber` is missing, not a string of 7 to 15 digits, or the session is not `SCAN_QR_CODE`. |
| `502` | WhatsApp refused the request, or the session has no connection. WhatsApp throttles pair codes per phone number, so wait before asking again. |
