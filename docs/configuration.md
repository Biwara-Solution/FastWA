# Configuration

FastWA reads its settings from environment variables at start. A value it cannot read stops the process before it listens, and the log line names the variable, never the value.

WAHA's names are kept where Wavely sets them, so Wavely's provisioner needs no change. Everything else starts with `FASTWA_`.

| Variable | Default | Meaning |
| --- | --- | --- |
| `WAHA_API_KEY` | none, required | The worker's admin API key. `WHATSAPP_API_KEY` is read when this is empty. It must be at least 32 characters: a shorter key stops the start, because every backup carries its Argon2id hash and a short key could be guessed offline. It is hashed into the store at every start, so changing it rotates the key. |
| `WAHA_API_KEY_FILE` | empty | Path of a file that holds the admin API key. When set, FastWA reads the key from the file, drops trailing whitespace and ignores `WAHA_API_KEY` and `WHATSAPP_API_KEY`. See [Secrets from files](#secrets-from-files). |
| `WAHA_WORKER_ID` | empty | Reported as `worker.id` by `GET /api/server/version`. |
| `FASTWA_BIND` | `0.0.0.0:3000` | Address and port to listen on. |
| `FASTWA_METRICS_BIND` | `0.0.0.0:9090` | Address and port of the `/metrics` listener. It has no key, so keep it on the private network. |
| `FASTWA_DATA_DIR` | `/data` | Directory that holds `fastwa.db` and the `spool` folder. The only writable path in the container. |
| `FASTWA_MASTER_KEY` | empty | 64 hex characters. When set, the store unseals at start. When empty, the worker starts sealed and `/readyz` answers `503` until the key arrives. |
| `FASTWA_MASTER_KEY_FILE` | empty | Path of a file that holds the master key. When set, it replaces `FASTWA_MASTER_KEY` the same way. |
| `FASTWA_WEBHOOK_ALLOW` | empty | Comma-separated hosts that a session's webhook URL may point to. Empty refuses every webhook URL. See below. |
| `FASTWA_MAX_BODY_BYTES` | `1048576` | Largest JSON request body. A bigger body gets `413`. |
| `FASTWA_MAX_MEDIA_BYTES` | `26214400` | Largest media file, 25 MiB. A media send declaring more, or streaming more than it declared, gets `413`. |
| `FASTWA_SPOOL_QUOTA_BYTES` | `2147483648` | Disk the encrypted media spool may use, 2 GiB. A send that would pass it gets `503`. |
| `WHATSAPP_FILES_LIFETIME` | `600` | Seconds a received file stays available at `GET /api/files/{token}` after the webhook that carries its URL is delivered, before it is deleted. A file that is never delivered is deleted this long after the 24-hour webhook retry window ends, counted from when the file arrived. See [api/media.md](api/media.md#get-apifilestoken). |
| `WAHA_BASE_URL` | `http://localhost:3000` | Prefix of the `media.url` in a `message` webhook. Trailing slashes are dropped. |
| `FASTWA_SIGNAL_CACHE_BYTES` | 8% of the container limit, at least 8 and at most 64 MiB | Bytes the Signal key cache may hold. It is anonymous memory and counts toward the 80% mark. `/metrics` shows `fastwa_signal_cache_bytes`, `fastwa_signal_cache_budget_bytes` and the hit and miss counters. |
| `FASTWA_FFMPEG_PATH` | `/usr/local/bin/ffmpeg` | The ffmpeg binary that converts videos. The image ships an LGPL build there. |
| `FASTWA_SCRATCH_DIR` | `/scratch` | Where a conversion writes its plaintext input and output. It must be a tmpfs, for example `--tmpfs /scratch:size=128m,uid=10001,mode=0700`; on any other filesystem a conversion is refused. |
| `FASTWA_RATE_LIMIT_PER_SECOND` | `100` | Requests per second each API key may sustain. |
| `FASTWA_RATE_LIMIT_BURST` | `200` | Requests a key may make at once before the limit bites. |
| `FASTWA_SEND_RATE_PER_SECOND` | `5` | Sends per second one key may make to one session (`sendText`, `sendSeen` and the media sends). One session's burst answers `429` for that session only; the key's own bucket above stays the ceiling for all of them. |
| `FASTWA_SEND_BURST` | `20` | Sends one key may make to one session at once before the per-session limit bites. |
| `FASTWA_CONCURRENT_STARTS` | `8` | WhatsApp handshakes allowed at the same time. |
| `FASTWA_START_DEADLINE_SECONDS` | `60` | Seconds a starting session may go without a QR code or a connection before it is marked `FAILED` with reason `start_failed` and retried with backoff. The count starts when the handshake slot is taken. A session waiting for a scan is not subject to it. |
| `FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS` | `120` | Seconds an inbound photo, video, voice note or document may take to download and decrypt. When it passes, the event is delivered with `media` `null`; see [api/webhooks.md](api/webhooks.md). |
| `FASTWA_RESEND_PENDING` | `false` | `true` or `false`. At start, and after the first `POST /api/v2/unseal` of a worker that started sealed, a send still `pending` from before a crash is sent once more under its own message id when `true`, and marked `unknown` when `false`. The resend runs before the sessions have connected: a send that finds its session not connected is marked `unknown`, never unsent. Keep `false` until spike S8 shows WhatsApp shows a resent id once. With `true`, the text of an in-flight send is kept encrypted in the store until the send settles. |
| `FASTWA_AUDIT_RETENTION_DAYS` | `90` | Days the worker keeps audit rows. It deletes older ones once an hour. See [api/audit.md](api/audit.md). |
| `FASTWA_LOG_LEVEL` | `info` | One of `error`, `warn`, `info`, `debug`, `trace`. |

## Container size

The memory limit of the container decides how many sessions a worker holds and whether it converts video. The figures come from the soak drill, which uses a fake protocol, so the library's own per-session caches are not in them. The 3 MiB a session is the design's figure and production must still confirm it from `/metrics`.

| Part | Memory |
| --- | --- |
| Process after 15 minutes at 300 sessions, 20 events and 5 sends a second | 24 MiB |
| Each session | 3 MiB |
| Signal key cache | 8% of the limit, at least 8 and at most 64 MiB |
| Media buffers, 4 running jobs | 4 MiB, not counting an image's thumbnail decode (see [open-work.md](open-work.md)) |
| One video conversion | 192 MiB of ffmpeg memory and up to 128 MiB of `/scratch`, which is charged to the container |

The worker stops taking sessions at 80% of the limit and refuses a conversion with `503` when less than 320 MiB is free.

| Limit for 300 sessions | MiB |
| --- | --- |
| Without video conversion | 1240 |
| With video conversion | 1600 |
| Recommended | 2048 |

A 384 MiB container holds 82 sessions and never converts video.

## Upgrades

Migrations only go forward, and a build refuses a store newer than itself. Turn off the orchestrator's automatic rollback for FastWA workers, or read the release notes before a release that carries a migration; see [Upgrade a worker](operations.md#upgrade-a-worker).

## Secrets from files

`WAHA_API_KEY_FILE` and `FASTWA_MASTER_KEY_FILE` let a Docker Swarm or Kubernetes secret reach the worker without a shell entrypoint: point the variable at the mounted file, for example `/run/secrets/fastwa_master_key`. The file is read once at start. Trailing whitespace, such as the newline an editor adds, is dropped.

- A `*_FILE` variable that is set wins over the plain variable of the same key. The plain variable is not read at all.
- A file that is missing, unreadable, empty, not text, not a regular file (a directory, a device or a pipe) or larger than 4096 bytes stops the start. The log line names the `*_FILE` variable and never the path or the content.
- On Linux, a file whose mode lets group or others read or write it is still used, and the worker logs a warning at start that names the variable and nothing else. Docker mounts secrets with mode `0444` by default, so set `mode` on the secret to `0400` to avoid the warning.
- The master key from a file must be 64 hex characters, like `FASTWA_MASTER_KEY`.
- An empty `*_FILE` variable counts as unset.

## Webhook allowlist

`FASTWA_WEBHOOK_ALLOW` is a comma-separated list of `host` or `host:port` entries, for example `channels:8080,hooks.internal`. A session whose webhook URL does not match is refused with `422`.

- A URL passes when its scheme is `http` or `https`, it has no user info, and its host equals an entry, ignoring case.
- An entry with a port matches only that port. A URL without a port counts as 80 for `http` and 443 for `https`.
- An entry without a port matches every port on that host.
- Entries are hosts, not URL prefixes, because a prefix such as `http://channels` also matches `http://channels.evil.com`.
- The sender resolves the host when it connects and dials only the addresses it checked. It drops loopback, unspecified, link-local, multicast and broadcast addresses, and the cloud metadata addresses `169.254.169.254`, `100.100.100.200`, `192.0.0.192` and `fd00:ec2::254`, unless an entry names that exact IP address (with or without a port). If no address is left, the attempt fails and is retried like any failed delivery. To deliver to a local service, list its IP, for example `127.0.0.1:9000`; listing the name `localhost` is not enough.
- The same rule decides which addresses a session's proxy may dial: loopback, link-local and metadata addresses are refused unless an entry names that exact IP.
- A name on the list may resolve to a private address (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`), because internal service names do. The operator vouches for the name; the resolver does not second-guess it.

## Ignored Wavely variables

Wavely also sets `WAHA_API_KEY_EXCLUDE_PATH`, `WAHA_DASHBOARD_ENABLED`, `WHATSAPP_SWAGGER_ENABLED`, `WAHA_LOG_FORMAT`, `WHATSAPP_DEFAULT_ENGINE` and `TZ`. FastWA has no dashboard or Swagger, always logs JSON and always leaves only `/ping`, `/healthz` and `/readyz` open, so it ignores them. `WAHA_PUBLIC_URL` is ignored; `WAHA_BASE_URL` builds the file links.

## Logs

Logs are JSON on standard output. A run of eight or more digits, a run of 32 or more hex characters, and digit groups split by single spaces or dashes that hold 10 or more digits in all are replaced with `[redacted]` before the line is written, so a phone number or a key cannot reach the log even by mistake. Message text, captions, keys and tokens are never passed to the logger.

Every response carries an `X-Request-Id` header. FastWA echoes the id a caller sends when it is 1 to 64 characters of letters, digits, `-`, `_` and `.`, and makes a new 16-letter id otherwise. A log line written while a request runs carries the id as `request_id` in its `span` field. At `FASTWA_LOG_LEVEL=debug` each request also writes one line with the method, the route pattern, the status and the time taken; it never carries the path, the query or the body. `/metrics`, on its own port, sets no id.

## Shutdown

On `SIGTERM` or Ctrl-C the worker stops accepting connections and gives requests in flight 30 seconds to finish. It then closes every running session, waiting up to 10 seconds. The total fits Wavely's 45-second grace period.

A shutdown keeps each session's stored status, so the next start resumes it. A session that was `WORKING` or `STARTING` starts again on its own. A session that was `SCAN_QR_CODE` is marked `STOPPED` at the next start, because the QR code it showed has expired and nobody may be there to scan a new one; start it again to get a fresh code. A `FAILED` or `STOPPED` session stays as it is. Only `POST /api/sessions/{name}/stop` writes `STOPPED`.
