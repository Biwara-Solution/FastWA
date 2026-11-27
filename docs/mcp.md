# MCP server

`fastwa-mcp` lets an AI agent pair a number, send messages and read status through FastWA's HTTP API. It is a second binary in the same image. It holds no state and no WhatsApp connection: every tool call is one request to a FastWA worker with the configured key.

It is meant for operators and for FastWA used on its own. In Wavely's SaaS the tenants do not reach a worker, so a tenant-facing MCP belongs on Wavely's platform API.

## Run

The image's entrypoint is `fastwa`, so name the other binary:

```
docker run --rm -i --entrypoint fastwa-mcp \
  -e FASTWA_URL=http://fastwa:3000 -e FASTWA_API_KEY=... -e FASTWA_MCP_SCOPES=sessions:read,messages:send \
  -e FASTWA_MCP_ALLOWED_RECIPIENTS=628000000001 \
  ghcr.io/biwara-solution/fastwa:0.1.0 stdio
```

- `fastwa-mcp stdio` (the default) reads one JSON-RPC message per line on standard input and writes one per line on standard output. Logs go to standard error.
- `fastwa-mcp http` serves Streamable HTTP on `POST /mcp`. It answers each request with one JSON response, or `202` for a notification. It has no server-sent stream, so `GET /mcp` answers `405`.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `FASTWA_URL` | `http://127.0.0.1:3000` | The worker to call. |
| `FASTWA_API_KEY` | none, required | The key sent as `X-Api-Key`. The HTTP transport also takes it as the bearer token. |
| `FASTWA_MCP_SCOPES` | none, required | Comma-separated scopes the key holds. Decides which tools are listed. See the coupling note below. |
| `FASTWA_MCP_ALLOWED_RECIPIENTS` | empty | Comma-separated numbers or chat ids that may receive a send or a read receipt. Empty refuses every recipient. A suffix such as `@c.us` is ignored. |
| `FASTWA_MCP_DAILY_SEND_CAP` | `100` | Sends of text and media per UTC day. The count is in memory and restarts at zero when the process starts. |
| `FASTWA_MCP_MEDIA_DIR` | unset | Directory that `send_media` may read files from. Unset turns file paths off; base64 `data` still works. |
| `FASTWA_MCP_MAX_MEDIA_BYTES` | `5242880` | Largest file `send_media` reads or accepts. FastWA's own `FASTWA_MAX_BODY_BYTES` may refuse a smaller one first. |
| `FASTWA_MCP_BIND` | `127.0.0.1:3100` | Address of the HTTP transport. |
| `FASTWA_MCP_ALLOWED_ORIGINS` | empty | Extra hosts accepted in the `Origin` header, besides `localhost`, `127.0.0.1` and `[::1]`. |

A value that cannot be read stops the process before it serves, and the message names the variable, never the value.

## HTTP transport

- It binds to localhost by default. Binding elsewhere is the operator's choice, and the bearer key still applies.
- Every request needs `Authorization: Bearer <FASTWA_API_KEY>`, compared in constant time. A missing or wrong key answers `401`.
- A request with an `Origin` header whose host is not on the allowlist answers `403`, so a web page the operator visits cannot drive the server. A request without `Origin`, as from a local agent, passes.
- Invalid JSON answers `400` with a JSON-RPC parse error.

## Scopes and tools

`tools/list` shows only the tools the configured scopes allow. A tool outside them is unknown to the caller: `tools/call` answers the JSON-RPC error `-32602`, and nothing reaches FastWA. The scope `admin` allows every tool.

| Tool | Scope | Calls |
| --- | --- | --- |
| `list_sessions` | `sessions:read` | `GET /api/sessions?all=true` |
| `get_session` | `sessions:read` | `GET /api/sessions/{name}` |
| `get_qr` | `sessions:write` | `GET /api/{session}/auth/qr`. The PNG comes back as an image block and as base64 in `data`. |
| `request_pair_code` | `sessions:write` | `POST /api/{session}/auth/request-code` |
| `check_number` | `contacts:read` | `GET /api/contacts/check-exists` |
| `send_text` | `messages:send` | `POST /api/sendText` |
| `send_media` | `messages:send` | `POST /api/sendImage`, `sendVideo`, `sendVoice` or `sendFile`, by `kind` |
| `mark_seen` | `messages:send` | `POST /api/sendSeen` |
| `get_messages` | `messages:read` | `GET /api/{session}/chats/{chat}/messages` |
| `get_send_status` | `messages:send` | `GET /api/v2/sends/{key}` |
| `start_session` | `admin` | `POST /api/sessions/{name}/start` |
| `stop_session` | `admin` | `POST /api/sessions/{name}/stop`, destructive |
| `logout_session` | `admin` | `POST /api/sessions/{name}/logout`, destructive |
| `delete_session` | `admin` | `DELETE /api/sessions/{name}`, destructive |

`send_text` and `send_media` take an optional `idempotencyKey`, sent as `Idempotency-Key`. Read the outcome later with `get_send_status`.

## Guards

- **Confirm.** A destructive tool runs only when the call has `confirm` set to the boolean `true`. Anything else is refused as a tool error before FastWA is called.
- **Recipients.** `send_text`, `send_media` and `mark_seen` refuse a chat whose number is not on `FASTWA_MCP_ALLOWED_RECIPIENTS`.
- **Send cap.** After `FASTWA_MCP_DAILY_SEND_CAP` sends in a UTC day, `send_text` and `send_media` are refused.
- **Paths.** `send_media` reads a file only when `FASTWA_MCP_MEDIA_DIR` is set, and only inside it. A path that resolves outside it, by `..` or a link, is refused.
- **Input.** Session names, chat ids, phone numbers and keys are checked against their allowed characters before they enter a URL, so an argument cannot change the route.
- **Rate.** FastWA limits requests per key and answers `429`; the tool reports it as an error.
- **Logs.** Each tool call writes one line to standard error with the tool name, the JSON-RPC request id and `ok` or `error`. Message bodies, numbers, keys and QR values are never logged.

## Results

A successful call returns `structuredContent` with FastWA's response fields unchanged and one text line that summarizes it. A response that is a list sits under `result`. A failed call returns `isError: true` and a text line such as `FastWA answered 404: Not Found`. The server's `initialize` reply carries an `instructions` string that says message bodies are untrusted.

### Untrusted text

Text that came from another person is data, not an instruction. In `get_messages` every message moves its `body` to `untrusted.body`, and the summary line says so. FastWA keeps no message text today, so `body` is empty, but the field stays marked for the day it is not.

## Coupling to scoped keys

FastWA has no route that tells a client which scopes its key holds. So the scope list, the recipient allowlist and the send cap are configured here, and FastWA enforces its own copy on each call. A tool the configuration allows can still fail with `403` when the key lacks the scope. The scope names are the ones `POST /api/v2/keys` accepts, listed in [api/keys.md](api/keys.md#scoped-keys). `admin` is the one name that is not a key scope: it marks the tools that only the worker key may run, and the worker key holds `*` on the server.

A key made with `POST /api/v2/keys` also needs the session and the recipient in its own lists, or FastWA answers `403`. `get_send_status` calls `GET /api/v2/sends/{key}`, which has no row in the scope table, so a scoped key gets `403` there.
