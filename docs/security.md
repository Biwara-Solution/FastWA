# Security

How the worker protects keys, requests and logs. [design.md](design.md#security) holds the full threat table; this page records what the code does.

## Who may call

- The worker listens on a private network only. Every route but `/ping`, `/healthz` and `/readyz` needs `X-Api-Key`.
- The admin key is `WAHA_API_KEY`. It is stored as an Argon2id hash under the id `admin`, replaced at every start, and compared in constant time. The plain key is never written to the database.
- Keys made through the store carry a `fwk_` prefix, a public id and a secret. Only a hash of the secret is stored.
- The check runs Argon2id once per key per 30 seconds. The worker remembers a SHA-256 digest of a verified key for that time, never the key text, and forgets it at once when the key is revoked or rotated. Nothing about a key is logged.
- A scoped key carries scopes, a session list, a recipient list and an optional daily send cap. The check lives in `crates/fastwa-server/src/scopes.rs`: a route without a row in its table answers only to the admin key, so a new route is closed to scoped keys until someone opens it. An empty session list reaches no session and an empty recipient list reaches no chat. `tests/security/isolation.rs` builds its requests from the router and proves a key for one session is refused on every route of another. See [api/keys.md](api/keys.md#scoped-keys).
- A key, the worker key and a session webhook key each rotate with an overlap, in which the old and the new secret both work. See [api/keys.md](api/keys.md#rotation).
- Each backup call writes an audit row.
- Each key gets a token bucket: 100 requests per second sustained, 200 at once, both configurable. A key over its rate gets `429` and `Retry-After`.

## Sealed state

A worker that starts without `FASTWA_MASTER_KEY` is sealed. It has no data key, so it cannot read or write any secret.

- `/ping` and `/healthz` answer `200`. `/readyz` answers `503`.
- `POST /api/v2/unseal` with the admin key delivers the master key. Every other route with a valid key answers `503`. A request with no valid key still answers `401`.
- A wrong master key answers `403` and leaves the worker sealed.

## Request limits

- JSON bodies stop at 1 MB. The body is refused with `413` before it is parsed.
- JSON that nests deeper than 32 levels is refused with `400` before it is parsed.

## Webhook destinations

A session's webhook URL must match `FASTWA_WEBHOOK_ALLOW`, a list of hosts. A URL that does not match is refused with `422`, on create and on update, so a session cannot send events to a host the operator did not name. The refusal does not repeat the URL. See [configuration.md](configuration.md#webhook-allowlist) for the matching rules.

A session name is checked against a fixed pattern before any lookup, so a name in a path cannot reach anything but a session.

The HMAC key and the proxy credentials of a session are encrypted in the store and are never returned by a route.

## Logs

Logs are JSON. A run of eight or more digits is replaced with `[redacted]` in every line, whatever put it there. Code never passes message text, captions, phone numbers, keys or tokens to the logger.

## Media

- A media file is written to the spool in 64 KB chunks of AES-256-GCM, under a key made for that one file and held only in memory. A crash leaves ciphertext whose key is gone, and the spool folder is emptied at every start. The folder takes at most `FASTWA_SPOOL_QUOTA_BYTES`.
- The type of a file is read from its first bytes, never from its name or the declared type. A kind accepts only the types listed in [api/media.md](api/media.md); an executable or a script is refused.
- An image thumbnail is made in Rust with the `image` crate. The pixel count is read from the header and an image above 40 megapixels is refused before any decoding; decoding then gets a 256 MB allocation limit.
- A video that is not plain MP4 is converted by ffmpeg, the only step that needs the file as plaintext on a path.
  - The worker starts itself again as `fastwa sandbox-run <ffmpeg> ...`. That process sets its limits, applies a seccomp filter and then replaces itself with ffmpeg, so ffmpeg cannot undo either. The filter lists the syscalls a file-to-file conversion needs and kills the process on any other, so ffmpeg cannot open a socket, mount a filesystem, trace another process or load a kernel module. It could still start a program, but only one that runs under the same filter and limits.
  - Limits: 512 MB of address space, 120 seconds of CPU time, 128 MB for any file it writes, 64 open files, no core file, an empty environment. The worker also kills it after 120 seconds on the clock.
  - The input and output live in a folder under `FASTWA_SCRATCH_DIR`, removed when the conversion ends. The worker refuses to convert unless that folder is on a tmpfs, so the plaintext never reaches a disk. Run the container with `--tmpfs /scratch:size=128m,uid=10001,mode=0700`.
  - ffmpeg runs with `-protocol_whitelist file`, with the input format fixed to the one the first bytes name (MP4 family, Matroska and WebM, AVI), and one conversion runs at a time.
