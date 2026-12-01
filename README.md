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

**FastWA** lets you run WhatsApp from your own server. One process keeps many WhatsApp numbers
connected and gives you a plain HTTP API for them: link a number, send text and media, and get
incoming messages posted to your webhook with a signature you can check. It is a single Rust
binary, shipped as a Docker image on GHCR.

The hard part of any messaging API is the send that times out. Did the message go out or not? If you
retry, you may message a customer twice. If you don't, you may drop it. In FastWA every send can carry
an `Idempotency-Key`. The same key never sends twice, and `GET /api/v2/sends/{key}` tells you what
happened to a send that timed out, so you can retry without guessing.

[Biwara Solution](https://biwarasolution.com) built FastWA for our own messaging and runs it in
production. We are a software house that makes custom software, workflow automation and AI
agents, and we keep FastWA open so you can run it too.

## What to expect

FastWA is light. A worker with no sessions idles at about 5 MiB of memory, and one with a linked
session at about 11 MiB (measured on 1.0.2). We aim for 300 sessions in a 2 GiB container, and the
soak numbers are in [docs/operations.md](docs/operations.md).

Your session keys, the outbox and the idempotency records are encrypted on disk under a key wrapped
by `FASTWA_MASTER_KEY`. If you leave that variable unset, the worker starts sealed and waits for you to
hand it the key with `POST /api/v2/unseal`, so the key never shows up in `docker inspect`. FastWA does
not keep message text. The history route returns ids and times with empty bodies.

The container runs read-only, as a non-root user, with every Linux capability dropped. You can give
each caller its own API key that only reaches the sessions, scopes and recipients you choose.

Webhooks are signed with HMAC-SHA512 and retried. An event that no receiver accepts goes to a
dead-letter table that you can replay later. A session's webhook may only point at hosts you list in
`FASTWA_WEBHOOK_ALLOW`.

The code forbids `unsafe`. Every test runs against a fake WhatsApp, so you don't need an account to
run the suite, and the logs never carry message text, phone numbers, keys or tokens.

## Quick start

You need Docker.

Make two secrets and keep them. The first is the admin API key, the second is the master key that
encrypts the session store. If you lose the master key, you lose every session on the volume.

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

`/scratch` has to be a tmpfs. The video converter writes plaintext there and refuses to run anywhere
else. Passing `FASTWA_MASTER_KEY` in the environment is fine for a first try. In production, leave it
unset and send the key with `POST /api/v2/unseal` after the worker starts. See
[docs/api/keys.md](docs/api/keys.md#post-apiv2unseal).

A session's webhook goes in its `config`. Its host must be in `FASTWA_WEBHOOK_ALLOW`, or the session
is refused with `422`.

### Requirements

- Docker. To build from source you need a Linux host and Rust **1.99.1** or newer (pinned in
  `rust-toolchain.toml`).
- A WhatsApp account you can link a device to. WhatsApp may restrict or ban any account that uses an
  unofficial client, and FastWA cannot change that.

## Configuration

FastWA reads environment variables when it starts. [docs/configuration.md](docs/configuration.md)
explains each one in full.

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

Every route except `/ping`, `/healthz` and `/readyz` needs an `X-Api-Key` header. The routes and
payloads follow WAHA's, so a client written for WAHA works with few changes. The routes FastWA does not
provide answer `501`, and [docs/api/unsupported.md](docs/api/unsupported.md) lists them.

| Page | What is in it |
| --- | --- |
| [Server](docs/api/server.md) | `/ping`, `/healthz`, `/readyz`, version, load and `/metrics` |
| [Sessions](docs/api/sessions.md) | create, read, change, start, stop, restart, logout, delete, move to another worker |
| [Pairing](docs/api/pairing.md) | QR code and pair code |
| [Sending](docs/api/sending.md) | text, location, contacts, reactions, seen, typing, and the status of a send by its key |
| [Media](docs/api/media.md) | image, video, voice and file sends, streamed upload, received files |
| [Messages](docs/api/messages.md) | edit, delete, recent message ids |
| [Chats](docs/api/chats.md) | archive, mark and delete chats, block a contact |
| [Contacts](docs/api/contacts.md) | number check, profile picture, LID lookup |
| [Directory](docs/api/directory.md) | chat and contact lists, presences, labels |
| [Groups](docs/api/groups.md) | group messages and members |
| [Group admin](docs/api/groups-admin.md) | create and change groups, manage who is in them |
| [Channels](docs/api/channels.md) | list, follow and mute channels, reject a call |
| [Status](docs/api/status.md) | post and delete a text status |
| [Profile](docs/api/profile.md) | your own name, about text, picture and presence |
| [Presence](docs/api/presence.md) | subscribe and read |
| [Webhooks](docs/api/webhooks.md) | the events FastWA sends, signing, retries, dead letters |
| [Keys](docs/api/keys.md) | authentication, scoped keys, rotation, unseal, backup |
| [Audit log](docs/api/audit.md) | the operator actions the worker records, and how to read them |

Beyond the shared routes, a few `v2` routes cover what WAHA has no answer for: streamed media upload,
scoped API keys, backups, moving a session to another worker, and load reporting.

## Documentation

| Document | What it covers |
| --- | --- |
| [Configuration](docs/configuration.md) | every environment variable, secrets from files, the webhook allowlist |
| [API pages](docs/api) | every route: purpose, request, response and each error status |
| [Operations](docs/operations.md) | metrics and alerts, runbooks, backups, soak numbers |
| [Security](docs/security.md) | how the worker protects keys, requests and logs |
| [Drills](docs/drills.md) | the crash, restart and soak drills |
| [MCP server](docs/mcp.md) | the `fastwa-mcp` binary for operators and agents |
| [Changelog](CHANGELOG.md) | every change, breaking ones first |
| [Decisions](docs/decisions.md) | choices made after the first build, and why |
| [Audits](docs/history/audits/2026-11-29-1620-superreview/00-INDEX.md) | the technical-debt sweep of 2026-11-29 and its ledger |

## Develop

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings -W clippy::pedantic
cargo test --workspace --locked
cargo deny check
cargo fmt --manifest-path fuzz/Cargo.toml --check
cargo check --manifest-path fuzz/Cargo.toml --locked
```

CI runs the same checks on every pull request. Run the tests on Linux, because they start a
server and use landlock and seccomp. On any other host, `sh gate/run.sh` runs them in a container. Tests live in `tests/`, one folder per feature, and none of them
needs a WhatsApp account. The drills in `tests/drills` are ignored by default.

Read [CONTRIBUTING.md](CONTRIBUTING.md) before you open a pull request. Report vulnerabilities as
described in [SECURITY.md](SECURITY.md), and see the [code of conduct](CODE_OF_CONDUCT.md) for how we
work together.

## Status

FastWA is at 1.x and runs in production at Biwara Solution. Every breaking change is in the
[changelog](CHANGELOG.md). WhatsApp changes without warning, so if something stops working, please
[open an issue](https://github.com/Biwara-Solution/FastWA/issues).

FastWA runs on [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), which implements the
WhatsApp protocol (MIT). It is an independent, unofficial client. WhatsApp and Meta have not
endorsed it, and WhatsApp can restrict or ban any account that uses one.

## License

FastWA is released under the [MIT License](LICENSE). Copyright © 2026 Biwara Solution. The bundled
software and its licences are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

<p align="center">
  <br>
  <a href="https://biwarasolution.com"><img alt="Biwara Solution" src="assets/brand/biwara-mark.svg" height="40"></a>
  <br>
  <sub>Built by <a href="https://biwarasolution.com">Biwara Solution</a>: custom software, workflow automation and AI agents.</sub>
</p>
