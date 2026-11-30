# FastWA

FastWA is a headless WhatsApp gateway. One process holds many WhatsApp sessions and exposes them over HTTP. It has a session, send, media and webhook API under `/api`, and native `v2` routes for streamed media, scoped keys, backups and moving sessions between workers. It is one Rust binary, shipped as a Docker image on GHCR, with no dashboard and no frontend.

The routes follow [WAHA](https://waha.devlike.pro/) for sessions, sending, groups, chats, contacts, labels, channels, status and profile, so a WAHA client can point at FastWA. [docs/api/unsupported.md](docs/api/unsupported.md) lists the WAHA routes FastWA does not provide; they answer `501`.

The target is 300 sessions in a 2 GiB container. Soak numbers are in [docs/operations.md](docs/operations.md).

## Start in 60 seconds

You need Docker.

Make two secrets and keep them. The first is the admin API key, the second is the master key that encrypts the session store. Losing the master key loses every session on the volume.

```
export FASTWA_API_KEY=$(openssl rand -hex 32)
export FASTWA_MASTER_KEY=$(openssl rand -hex 32)

docker run -d --name fastwa -p 3000:3000 -v fastwa-data:/data \
  --tmpfs /scratch:size=128m,uid=10001,mode=0700 \
  -e FASTWA_API_KEY -e FASTWA_MASTER_KEY \
  ghcr.io/biwara-solution/fastwa:1.1.0
```

Check that it is up, create a session and fetch its QR code:

```
curl http://localhost:3000/ping

curl -X POST http://localhost:3000/api/sessions \
  -H "X-Api-Key: $FASTWA_API_KEY" -H 'Content-Type: application/json' \
  -d '{"name": "alpha", "start": true}'

curl http://localhost:3000/api/alpha/auth/qr -H "X-Api-Key: $FASTWA_API_KEY" -o qr.png
```

Scan `qr.png` in WhatsApp under Linked devices. When `GET /api/sessions/alpha` shows `"status": "WORKING"`, send a message:

```
curl -X POST http://localhost:3000/api/sendText \
  -H "X-Api-Key: $FASTWA_API_KEY" -H 'Content-Type: application/json' \
  -d '{"session": "alpha", "chatId": "628000000000@c.us", "text": "Hello"}'
```

`/scratch` must be a tmpfs: the video converter writes plaintext there, and refuses to run anywhere else. Passing `FASTWA_MASTER_KEY` in the environment is fine for a first try. In production leave it unset: the worker then starts sealed and takes the key from `POST /api/v2/unseal`, so the key never shows in `docker inspect`. See [docs/api/keys.md](docs/api/keys.md#post-apiv2unseal).

A session's webhook is set in its `config`. Its host must be listed in `FASTWA_WEBHOOK_ALLOW`, or the session is refused with `422`.

## Configuration

FastWA reads environment variables at start. [docs/configuration.md](docs/configuration.md) has the full text for each.

| Variable | Default | Meaning |
| --- | --- | --- |
| `FASTWA_API_KEY` | required | Admin API key. |
| `FASTWA_WORKER_ID` | empty | Reported as `worker.id` by `GET /api/server/version`. |
| `FASTWA_BIND` | `0.0.0.0:3000` | API address. |
| `FASTWA_METRICS_BIND` | `0.0.0.0:9090` | `/metrics` address. It has no key. |
| `FASTWA_DATA_DIR` | `/data` | Holds `fastwa.db` and the media spool. |
| `FASTWA_MASTER_KEY` | empty | 64 hex characters. Empty starts the worker sealed. |
| `FASTWA_WEBHOOK_ALLOW` | empty | Hosts a session webhook may point to. Empty refuses all. |
| `FASTWA_MAX_BODY_BYTES` | `1048576` | Largest JSON body. |
| `FASTWA_MAX_MEDIA_BYTES` | `26214400` | Largest media file. |
| `FASTWA_SPOOL_QUOTA_BYTES` | `2147483648` | Disk the media spool may use. |
| `FASTWA_FILES_LIFETIME` | `600` | Seconds a received file stays downloadable. |
| `FASTWA_BASE_URL` | `http://localhost:3000` | Prefix of `media.url` in webhooks. |
| `FASTWA_FFMPEG_PATH` | `/usr/local/bin/ffmpeg` | ffmpeg binary. |
| `FASTWA_SCRATCH_DIR` | `/scratch` | Conversion scratch space, must be a tmpfs. |
| `FASTWA_RATE_LIMIT_PER_SECOND` | `100` | Sustained requests per key per second. |
| `FASTWA_RATE_LIMIT_BURST` | `200` | Burst size per key. |
| `FASTWA_CONCURRENT_STARTS` | `8` | WhatsApp handshakes at once. |
| `FASTWA_RESEND_PENDING` | `false` | Resend a send left `pending` by a crash. |
| `FASTWA_LOG_LEVEL` | `info` | `error`, `warn`, `info`, `debug` or `trace`. |

The MCP server has its own variables, listed in [docs/mcp.md](docs/mcp.md).

## API

Every route except `/ping`, `/healthz` and `/readyz` needs an `X-Api-Key` header.

| Page | Routes |
| --- | --- |
| [Server](docs/api/server.md) | `/ping`, `/healthz`, `/readyz`, version, load, `/metrics` |
| [Sessions](docs/api/sessions.md) | create, read, change, start, stop, restart, logout, delete, move to another worker |
| [Pairing](docs/api/pairing.md) | QR code and pair code |
| [Sending](docs/api/sending.md) | text, seen, typing, send status by idempotency key |
| [Media](docs/api/media.md) | image, video, voice and file sends, streamed upload, received files |
| [Messages](docs/api/messages.md) | edit, delete, recent message ids |
| [Contacts](docs/api/contacts.md) | number check, profile picture, LID lookup in both directions |
| [Groups](docs/api/groups.md) | participant list of a group |
| [Presence](docs/api/presence.md) | subscribe and read |
| [Webhooks](docs/api/webhooks.md) | the events FastWA sends, signing, retries, dead letters |
| [Keys](docs/api/keys.md) | authentication, scoped keys, rotation, unseal, backup |
| [Audit log](docs/api/audit.md) | the operator actions the worker records, and how to read them |

Other pages: [operations and runbooks](docs/operations.md), [security](docs/security.md), [MCP server](docs/mcp.md).

## What it does and does not do

- It implements only the routes Wavely and the alert relay use. Groups work in three ways: text and image sends to a group chat id, `message` and `message.any` webhook events for text messages in a group (with `participant`), and the participant list of a group. Group admin, group creation, joining a group, group events other than messages, channels, status posts, labels and calls are not there. There is no dashboard and no Swagger page.
- `GET /api/server/version` answers `"engine": "FASTWA"` and lists the features the worker supports.
- A send takes an `Idempotency-Key`. The same key never sends twice, and `GET /api/v2/sends/{key}` tells whether a send that timed out went out.
- Message text is never stored. The history route returns ids and times with empty bodies.
- Session keys, the outbox and idempotency rows are encrypted at rest under a key wrapped by `FASTWA_MASTER_KEY`.
- Webhooks carry `sentAt`, stamped and signed again on every attempt, and an event that no receiver accepts goes to a dead-letter table that can be replayed.
- A session takes one webhook, a duplicate name answers `409`, and `name` is required on create. See [docs/api/sessions.md](docs/api/sessions.md).
- Native `v2` routes add streamed media upload, scoped API keys, backups, moving a session between workers, and load reporting.

## Credits

FastWA runs on [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), which implements the WhatsApp protocol (MIT).

FastWA is an unofficial client. WhatsApp can restrict or ban any account that uses one, and no gateway changes that.

## Licence

MIT, see [LICENSE](LICENSE). Bundled software and its licences are listed in [THIRD_PARTY.md](THIRD_PARTY.md).
