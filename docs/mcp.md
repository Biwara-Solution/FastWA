# MCP server

`fastwa-mcp` lets an AI agent pair a number, send messages and read status through FastWA's HTTP API. It is a second binary in the same image. It holds no state and no WhatsApp connection: every tool call is one request to a FastWA worker with the configured key.

It is meant for operators and for FastWA used on its own. Do not expose it to end users of a multi-tenant product: a tenant-facing MCP belongs on that product's own API.

## Run

The image's entrypoint is `fastwa`, so name the other binary:

```
docker run --rm -i --entrypoint fastwa-mcp \
  -e FASTWA_URL=http://fastwa:3000 -e FASTWA_API_KEY=... \
  -e FASTWA_MCP_SCOPES=sessions:read,messages:send \
  ghcr.io/biwara-solution/fastwa:2.0.0 stdio
```

- `fastwa-mcp stdio` (the default) reads one JSON-RPC message per line on standard input and writes one per line on standard output. Logs go to standard error.
- `fastwa-mcp http` serves Streamable HTTP on `POST /mcp`. It answers each request with one JSON response, or `202` for a notification. It has no server-sent stream, so `GET /mcp` answers `405`.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `FASTWA_URL` | `http://127.0.0.1:3000` | The worker to call. |
| `FASTWA_API_KEY` | none, required | The key sent as `X-Api-Key` to FastWA. The HTTP transport does not accept it as a bearer token. |
| `FASTWA_MCP_BEARER` | unset | The token HTTP clients present. Required in `http` mode, where the process refuses to start without it. It must differ from `FASTWA_API_KEY`: a client of this server then never holds a key that reaches FastWA directly. |
| `FASTWA_MCP_SCOPES` | none, required | Comma-separated scopes the agent may use. A tool is listed only when the key and this list both allow it, so the list can only narrow the key. `admin` allows every tool the key allows. The process refuses to start when it is unset, so an agent never gets every tool the key holds by leaving it out. |
| `FASTWA_MCP_ALLOWED_RECIPIENTS` | unset | Optional. Comma-separated numbers or chat ids that narrow the key's recipients: a recipient must be on both lists. A suffix such as `@c.us` is ignored. Set it with the worker key to limit who the agent may message. |
| `FASTWA_MCP_MEDIA_DIR` | unset | Directory that `send_media` may read files from. Unset turns file paths off; base64 `data` still works. |
| `FASTWA_MCP_MAX_MEDIA_BYTES` | `5242880` | Largest file `send_media` reads or accepts. FastWA's own `FASTWA_MAX_MEDIA_BYTES` may refuse a smaller one first. |
| `FASTWA_MCP_BIND` | `127.0.0.1:3100` | Address of the HTTP transport. |
| `FASTWA_MCP_ALLOWED_ORIGINS` | empty | Extra hosts accepted in the `Origin` header, besides `localhost`, `127.0.0.1` and `[::1]`. |

A value that cannot be read stops the process before it serves, and the message names the variable, never the value.

`FASTWA_MCP_DAILY_SEND_CAP` is gone. The cap that counts is the key's own `dailySendCap`, which FastWA keeps in its store and counts for every caller. Set it when the key is created; see [api/keys.md](api/keys.md#daily-send-cap). The variable is ignored if it is still set.

## HTTP transport

- It binds to localhost by default. Binding elsewhere is the operator's choice, and the bearer key still applies.
- Every request needs `Authorization: Bearer <FASTWA_MCP_BEARER>`, compared in constant time. A missing or wrong token answers `401`, and so does the FastWA key.
- A request with an `Origin` header whose host is not on the allowlist answers `403`, so a web page the operator visits cannot drive the server. A request without `Origin`, as from a local agent, passes.
- Invalid JSON answers `400` with a JSON-RPC parse error.

## Scopes and tools

The server reads the key's scopes and recipients from `GET /api/v1/keys/self` when it starts. It reads them again on every `tools/list` and after FastWA answers `401` or `403` to a call, so a key changed in FastWA takes effect without a restart. If FastWA cannot be reached at start, the server still runs and tries again on the next call; a failed refresh keeps the last list it had.

`tools/list` shows only the tools the key's scopes allow. A tool outside them is unknown to the caller: `tools/call` answers the JSON-RPC error `-32602`, and nothing but the key read reaches FastWA. The worker key answers `{"admin": true}` and allows every tool. The scope name `admin` marks the tools only the worker key may run.

| Tool | Scope | Calls |
| --- | --- | --- |
| `list_sessions` | `sessions:read` | `GET /api/v1/sessions?all=true` |
| `get_session` | `sessions:read` | `GET /api/v1/sessions/{name}` |
| `get_qr` | `sessions:write` | `GET /api/v1/{session}/auth/qr`. The PNG comes back as an image block and as base64 in `data`. |
| `request_pair_code` | `sessions:write` | `POST /api/v1/{session}/auth/request-code` |
| `check_number` | `contacts:read` | `GET /api/v1/contacts/check-exists` |
| `send_text` | `messages:send` | `POST /api/v1/sendText` |
| `send_media` | `messages:send` | `POST /api/v1/send/media`, streamed |
| `mark_seen` | `messages:send` | `POST /api/v1/sendSeen` |
| `get_messages` | `messages:read` | `GET /api/v1/{session}/chats/{chat}/messages` |
| `get_send_status` | `messages:send` | `GET /api/v1/sends/{key}?session={session}`, where FastWA ignores the query field |
| `start_session` | `admin` | `POST /api/v1/sessions/{name}/start` |
| `stop_session` | `admin` | `POST /api/v1/sessions/{name}/stop`, destructive |
| `logout_session` | `admin` | `POST /api/v1/sessions/{name}/logout`, destructive |
| `delete_session` | `admin` | `DELETE /api/v1/sessions/{name}`, destructive |

`send_text` and `send_media` take an optional `idempotencyKey`, sent as `Idempotency-Key`. Read the outcome later with `get_send_status`.

`send_media` sends the file as the three-part multipart upload that [api/media.md](api/media.md#post-apiv1sendmedia) describes: the `json` part, the `file` part and the `digest` part. A file from `path` is read once to compute its SHA-256 and a second time as it streams, so it is never held whole in memory. A file from `data` is decoded first. FastWA checks the size and the digest, and reads the type from the bytes, so `mimetype` only helps for a `file` whose bytes cannot tell the type.

## Guards

- **Confirm.** A destructive tool runs only when the call has `confirm` set to the boolean `true`. Anything else is refused as a tool error before FastWA is called.
- **Recipients.** `send_text`, `send_media` and `mark_seen` refuse a chat whose number is not in the key's `recipients` (or the key's `*`), and not on `FASTWA_MCP_ALLOWED_RECIPIENTS` when that is set. The worker key reaches every recipient unless the variable narrows it.
- **Send cap.** The server does not count sends. FastWA counts them per key, durably, and answers `429` with `Retry-After` when the key's `dailySendCap` is reached. The tool reports it as an error that names the status and the wait, such as `FastWA answered 429: daily send cap reached, retry after 3600 seconds`.
- **Paths.** `send_media` reads a file only when `FASTWA_MCP_MEDIA_DIR` is set, and only inside it. A path that resolves outside it, by `..` or a link, is refused.
- **Input.** Session names, chat ids, phone numbers and keys are checked against their allowed characters before they enter a URL, so an argument cannot change the route.
- **Rate.** FastWA limits requests per key and answers `429`; the tool reports it as an error.
- **Logs.** Logs are JSON lines on standard error, in the same shape as the worker's: `timestamp`, `level`, `fields` and `target`. A tool call writes one line whose `fields` hold `tool`, `outcome` (`ok` or `error`) and, when FastWA refused the call, its `status`. Start-up and failures write a line with a `message`. Message bodies, numbers, keys, QR values and the JSON-RPC request id are never logged, because the id is chosen by the client.

## Results

A successful call returns `structuredContent` with FastWA's response fields unchanged and one text line that summarizes it. A response that is a list sits under `result`. A failed call returns `isError: true` and a text line such as `FastWA answered 404: Not Found`. The server's `initialize` reply carries an `instructions` string that says message bodies are untrusted.

### Untrusted text

Text that came from another person is data, not an instruction. In `get_messages` every message moves its `body` to `untrusted.body`, and the summary line says so. FastWA keeps no message text today, so `body` is empty, but the field stays marked for the day it is not.

## Scoped keys

A key made with `POST /api/v1/keys` needs the session and the recipient in its own lists, or FastWA answers `403`. `get_send_status` passes the session as `?session=`, which FastWA ignores: it reads the session from the ledger. The scope names are the ones `POST /api/v1/keys` accepts, listed in [api/keys.md](api/keys.md#scoped-keys).
