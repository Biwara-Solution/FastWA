<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/fastwa-banner-dark.svg">
    <img alt="FastWA by Biwara Solution: a headless WhatsApp gateway in one Rust binary" src="assets/brand/fastwa-banner-light.svg" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/Biwara-Solution/FastWA/actions/workflows/checks.yml"><img alt="CI" src="https://github.com/Biwara-Solution/FastWA/actions/workflows/checks.yml/badge.svg"></a>
  <a href="https://github.com/Biwara-Solution/FastWA/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/Biwara-Solution/FastWA?color=217AFF"></a>
  <a href="docs/api/sessions.md"><img alt="API docs" src="https://img.shields.io/badge/docs-API%20pages-217AFF.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-217AFF.svg"></a>
  <img alt="Rust 1.99.1" src="https://img.shields.io/badge/rust-1.99.1-217AFF.svg">
  <img alt="unsafe forbidden" src="https://img.shields.io/badge/unsafe-forbidden-217AFF.svg">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#api">API</a> ·
  <a href="docs/operations.md">Operations</a> ·
  <a href="docs/security.md">Security</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

---

**FastWA** is a headless WhatsApp gateway written in Rust. One process holds many WhatsApp sessions and
exposes them over HTTP: pair a number, send text and media, receive messages as signed webhooks. It is
one binary, shipped as a Docker image on GHCR, with no dashboard and no frontend.

It is built for the part that usually goes wrong: **a send that times out and may or may not have gone
out.** Every send can carry an `Idempotency-Key`. The same key never sends twice, and
`GET /api/v2/sends/{key}` tells you whether a send that timed out reached WhatsApp, so your retry logic
never messages a customer twice.

FastWA is made and maintained by [Biwara Solution](https://biwarasolution.com), a software house that
builds custom software, workflow automation and AI agents. We run it in production for our own
messaging.

## Why FastWA

- **Sends at most once.** An idempotent send is recorded before it leaves the worker, survives a crash
  and a restart, and is never repeated. Inbound messages reach your webhook at least once.
- **Small.** The target is 300 sessions in a 2 GiB container. A worker with no sessions idles at about
  5 MiB; one with a linked session at about 11 MiB (measured on 1.0.2). The soak numbers are in
  [docs/operations.md](docs/operations.md).
- **Encrypted at rest.** Session keys, the outbox and idempotency rows are encrypted under a key
  wrapped by `FASTWA_MASTER_KEY`. Leave the variable unset and the worker starts sealed: the key
  arrives through `POST /api/v2/unseal` and never shows in `docker inspect`.
- **No message text stored.** The history route returns ids and times with empty bodies.
- **Locked down.** It runs read-only, as a non-root user, with every Linux capability dropped.
  Scoped API keys limit a caller to chosen sessions, scopes and recipients.
- **Webhooks you can trust.** Each attempt is stamped and signed with HMAC-SHA512, retried, and an
  event that no receiver accepts goes to a dead-letter table that can be replayed. A webhook may only
  point at hosts you list in `FASTWA_WEBHOOK_ALLOW`.
- **Careful by default.** `unsafe` is forbidden, every test runs against a fake WhatsApp, so no test
  needs an account, and logs never carry message text, numbers, keys or tokens.

## Quick start

You need Docker.

Make two secrets and keep them. The first is the admin API key, the second is the master key that
encrypts the session store. Losing the master key loses every session on the volume.

```bash
export FASTWA_API_KEY=$(openssl rand -hex 32)
export FASTWA_MASTER_KEY=$(openssl rand -hex 32)

docker run -d --name fastwa -p 3000:3000 -v fastwa-data:/data \
  --tmpfs /scratch:size=128m,uid=10001,mode=0700 \
  -e FASTWA_API_KEY -e FASTWA_MASTER_KEY \
  ghcr.io/biwara-solution/fastwa:1.1.0
```

Check that it is up, create a session and fetch its QR code:

```bash
curl http://localhost:3000/ping

curl -X POST http://localhost:3000/api/sessions \
  -H "X-Api-Key: $FASTWA_API_KEY" -H 'Content-Type: application/json' \
  -d '{"name": "alpha", "start": true}'

curl http://localhost:3000/api/alpha/auth/qr -H "X-Api-Key: $FASTWA_API_KEY" -o qr.png
```

Scan `qr.png` in WhatsApp under Linked devices. When `GET /api/sessions/alpha` shows
`"status": "WORKING"`, send a message:

```bash
curl -X POST http://localhost:3000/api/sendText \
  -H "X-Api-Key: $FASTWA_API_KEY" -H 'Content-Type: application/json' \
  -d '{"session": "alpha", "chatId": "628000000000@c.us", "text": "Hello"}'
```

`/scratch` must be a tmpfs: the video converter writes plaintext there, and refuses to run anywhere
else. Passing `FASTWA_MASTER_KEY` in the environment is fine for a first try. In production leave it
unset: the worker then starts sealed and takes the key from `POST /api/v2/unseal`. See
[docs/api/keys.md](docs/api/keys.md#post-apiv2unseal).

A session's webhook is set in its `config`. Its host must be listed in `FASTWA_WEBHOOK_ALLOW`, or the
session is refused with `422`.

### Requirements

- Docker, or a Linux host if you build from source with Rust **1.99.1** or newer (pinned in
  `rust-toolchain.toml`).
- A WhatsApp account you can link a device to. WhatsApp may restrict or ban any account that uses an
  unofficial client; FastWA cannot change that.

## Configuration

FastWA reads environment variables at start. [docs/configuration.md](docs/configuration.md) has the
full text for each.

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
| [Contacts](docs/api/contacts.md) | number check, profile picture, LID lookup |
| [Groups](docs/api/groups.md) | send to a group, group messages, participants |
| [Presence](docs/api/presence.md) | subscribe and read |
| [Webhooks](docs/api/webhooks.md) | the events FastWA sends, signing, retries, dead letters |
| [Keys](docs/api/keys.md) | authentication, scoped keys, rotation, unseal, backup |
| [Audit log](docs/api/audit.md) | the operator actions the worker records, and how to read them |

What it does not do: channels, status posts, labels and calls are not there, group events other than
messages are never sent, and there is no dashboard or Swagger page. `GET /api/server/version` answers
`"engine": "FASTWA"` and lists the optional features the worker supports. Native `v2` routes add
streamed media upload, scoped API keys, backups, moving a session between workers, and load reporting.

## Documentation

| Document | What it covers |
| --- | --- |
| [Configuration](docs/configuration.md) | every environment variable, secrets from files, the webhook allowlist |
| [API pages](docs/api) | every route: purpose, request, response and every error status |
| [Operations](docs/operations.md) | metrics and alerts, runbooks, backups, soak numbers |
| [Security](docs/security.md) | what the worker does to protect keys, requests and logs |
| [Drills](docs/drills.md) | the crash, restart and soak drills |
| [MCP server](docs/mcp.md) | the `fastwa-mcp` binary for operators and agents |
| [Changelog](CHANGELOG.md) | every change, breaking ones first |

## Develop

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic
cargo test --workspace
cargo deny check
```

CI runs the same four on every pull request. Run the tests on Linux: they start a server and use
landlock and seccomp. Tests live in `tests/`, one folder per feature, and use a fake WhatsApp, so none
needs an account. `tests/drills` is ignored by default.

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, [SECURITY.md](SECURITY.md) to
report a vulnerability, and the [code of conduct](CODE_OF_CONDUCT.md) for how we work together.

## Status

FastWA is at **1.x** and runs in production for Biwara Solution. Every breaking change is listed in
the [changelog](CHANGELOG.md). WhatsApp changes without notice; if something stops working, please
[open an issue](https://github.com/Biwara-Solution/FastWA/issues).

FastWA runs on [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), which implements the
WhatsApp protocol (MIT). It is an independent, unofficial client. It is not affiliated with or
endorsed by WhatsApp or Meta, and WhatsApp can restrict or ban any account that uses one.

## License

FastWA is released under the [MIT License](LICENSE). Copyright © 2026 Biwara Solution. Bundled
software and its licences are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

<p align="center">
  <br>
  <a href="https://biwarasolution.com"><img alt="Biwara Solution" src="assets/brand/biwara-mark.svg" height="40"></a>
  <br>
  <sub>Built by <a href="https://biwarasolution.com">Biwara Solution</a>: custom software, workflow automation and AI agents.</sub>
</p>
