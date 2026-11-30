# Security

How the worker protects keys, requests and logs. [design.md](design.md#security) holds the full threat table; this page records what the code does.

## Who may call

- The worker listens on a private network only. Every route but `/ping`, `/healthz` and `/readyz` needs `X-Api-Key`.
- The admin key is `WAHA_API_KEY`. It is stored as an Argon2id hash under the id `admin`, replaced at every start. The plain key is never written to the database. A request is checked against an HMAC-SHA256 of the key held in memory, with a constant-time compare, so no request runs Argon2id.
- Keys made through the store carry a `fwk_` prefix, a public id and a 256-bit random secret. Only an HMAC-SHA256 of the secret, under a random 32-byte store secret kept in the `meta` table, is stored. The check is one HMAC and a constant-time compare, so a request with a made-up key costs no memory.
- The admin key is at least 32 characters, and the worker refuses a shorter one at start, but it is still chosen by a person, so the stored hash stays Argon2id. It runs once at each start and once for each worker key rotation, at most 2 at a time, and never for a request. The digest the requests use is kept in memory only. Running Argon2id for each check left a 19 MiB block in the allocator arena of each blocking thread, which showed as RSS growth in the soak.
- A peer address that fails 10 key checks in 60 seconds gets `429` until the window ends, before any hash runs. The limit reads the TCP peer, so it does not see past a proxy.
- The worker remembers a SHA-256 digest of a verified key for 30 seconds, never the key text, and forgets it at once when the key is revoked or rotated. A check that started before a revoke or rotation never stores its result, so a slow check cannot bring the old key back into the memory. Nothing about a key is logged.
- A scoped key carries scopes, a session list, a recipient list and an optional daily send cap. The check lives in `crates/fastwa-server/src/scopes.rs`: a route without a row in its table answers only to the admin key, so a new route is closed to scoped keys until someone opens it. An empty session list reaches no session and an empty recipient list reaches no chat. `tests/security/isolation.rs` builds its requests from the router and proves a key for one session is refused on every route of another. See [api/keys.md](api/keys.md#scoped-keys).
- A key, the worker key and a session webhook key each rotate with an overlap, in which the old and the new secret both work. See [api/keys.md](api/keys.md#rotation).
- Each backup call writes an audit row.
- Each key gets a token bucket: 100 requests per second sustained, 200 at once, both configurable. A key over its rate gets `429` and `Retry-After`.

## Sealed state

A worker that starts without `FASTWA_MASTER_KEY` is sealed. It has no data key, so it cannot read or write any secret.

- `/ping` and `/healthz` answer `200`. `/readyz` answers `503`.
- `POST /api/v2/unseal` with the admin key delivers the master key. Every other route with a valid key answers `503`. A request with no valid key still answers `401`.
- A wrong master key answers `403` and leaves the worker sealed.
- A store that holds sealed rows but no wrapped data key is corrupt. `POST /api/v2/unseal` answers `500` and mints no new key, so a damaged `meta` table cannot silently replace the key that the rows were sealed under. A store with no sealed rows mints its data key on the first unseal.

## Chat ids at rest

The outbox, the dead-letter table and the recent-message table hold a keyed hash of each chat id, made with the data key, and never the id. Per-chat delivery order compares hashes, so it works as before. A snapshot taken with a `backup:export` key therefore shows no JID without the master key. The hash is the only chat column, so a row read back from the outbox has no chat id.

## Metrics

`GET /metrics` is served on its own port (`FASTWA_METRICS_BIND`, default 9090) and needs no key, so that port belongs on the private network and never on a public route. The only label is the session status. No series carries a session name, a chat id, a phone number, a key, a token or message text; the metrics test checks this against a worker that holds all of them.

## Request limits

- JSON bodies stop at 1 MB. The body is refused with `413` before it is parsed.
- JSON that nests deeper than 32 levels is refused with `400` before it is parsed.

## Webhook destinations

A session's webhook URL must match `FASTWA_WEBHOOK_ALLOW`, a list of hosts. A URL that does not match is refused with `422`, on create and on update, so a session cannot send events to a host the operator did not name. The refusal does not repeat the URL. The name check alone cannot stop a listed name that resolves to a loopback, link-local or metadata address, so the sender resolves the name itself, drops those addresses unless an entry names the exact IP, and connects only to the addresses it checked. A name that re-resolves between the check and the connect cannot change the target. See [configuration.md](configuration.md#webhook-allowlist) for the matching rules.

A session name is checked against a fixed pattern before any lookup, so a name in a path cannot reach anything but a session.

The HMAC key and the proxy credentials of a session are encrypted in the store and are never returned by a route.

## Process hardening

The first thing `fastwa` does, before it reads its configuration, is set `RLIMIT_CORE` to 0 and mark the process non-dumpable (`PR_SET_DUMPABLE` 0). A crash leaves no core file, and another process of the same user cannot attach to it with `ptrace` or read `/proc/<pid>/mem`. If either call fails the worker exits. `crates/fastwa-server/src/hardening.rs` does this with `rustix`, so the crates keep `#![forbid(unsafe_code)]`.

Secrets are held in types that wipe their memory when dropped:

- `Redacted` zeroizes its text on drop. The admin key, the master key text, the session proxy and webhook key, and every key issued by `/api/v2/keys` travel in it.
- The data key and the master key are `Zeroizing` arrays, and a decrypted secret is a `Zeroizing` buffer.
- The request body of a JSON route is wiped after it is parsed, when the buffer is not shared with another owner. This covers the master key sent to `POST /api/v2/unseal`.
- The environment variable that carried `FASTWA_MASTER_KEY` or `WAHA_API_KEY` stays in the process environment. Once the process is non-dumpable, `/proc/<pid>/environ` belongs to root and no other user can read it. In production leave `FASTWA_MASTER_KEY` unset and deliver the key with `POST /api/v2/unseal`.

Memory that a dependency owns is outside this: hyper's read buffers, the TLS library and whatsapp-rust's own state are not wiped. The non-dumpable flag and the container flags below are what protect them.

### Container flags

The stack file sets these on every worker. The process hardening above is a second layer, not a replacement.

| Flag | Compose key | Why |
| --- | --- | --- |
| `--ulimit core=0` | `ulimits: {core: 0}` | No core file, even if the process flag were lost |
| `--memory-swap` equal to `--memory`, `--memory-swappiness 0` | `memswap_limit` equal to `mem_limit`, `mem_swappiness: 0` | Keys never reach swap |
| `--cap-drop ALL` | `cap_drop: [ALL]` | No capability, so no `ptrace` of another process and no `CAP_SYS_ADMIN` |
| `--security-opt no-new-privileges` | `security_opt: [no-new-privileges:true]` | A child cannot gain privileges |
| `--read-only` | `read_only: true` | Only `/data` and the tmpfs paths are writable |
| `--user 10001:10001` | `user: "10001:10001"` | Not root |
| `--pids-limit 256` | `pids_limit: 256` | A runaway child cannot fork without bound |
| default seccomp profile | none; do not set `seccomp=unconfined` | `ptrace` stays filtered |
| host `kernel.core_pattern` that names no handler | host setting | A host that pipes cores to a handler can still receive them from a process that is dumpable |

A Swarm stack cannot set three of these: `docker stack` refuses `pids_limit` and has no `memswap_limit` or `mem_swappiness`. On Swarm the swap row holds only when the host has swap off, and the process limit is not set. `docker run` and plain Compose take all of them.

## Logs

Logs are JSON. A run of eight or more digits, a run of 32 or more hex characters, and digit groups split by single spaces or dashes that hold 10 or more digits in all are replaced with `[redacted]` in every line, whatever put it there. Code never passes message text, captions, phone numbers, keys or tokens to the logger.

## Media

- A media file is written to the spool in 64 KB chunks of AES-256-GCM, under a key made for that one file and held only in memory. A crash leaves ciphertext whose key is gone, and the spool folder is emptied at every start. The folder takes at most `FASTWA_SPOOL_QUOTA_BYTES`.
- The type of a file is read from its first bytes, never from its name or the declared type. A kind accepts only the types listed in [api/media.md](api/media.md); an executable or a script is refused.
- An image thumbnail is made in Rust with the `image` crate. The pixel count is read from the header and an image above 40 megapixels is refused before any decoding; decoding then gets a 256 MB allocation limit.
- A video that is not plain MP4 is converted by ffmpeg, the only step that needs the file as plaintext on a path.
  - The worker starts itself again as `fastwa sandbox-run <ffmpeg> ...`. That process sets its limits, applies a seccomp filter and then replaces itself with ffmpeg, so ffmpeg cannot undo either. The filter lists the syscalls a file-to-file conversion needs and kills the process on any other, so ffmpeg cannot open a socket, mount a filesystem, trace another process or load a kernel module. It could still start a program, but only one that runs under the same filter and limits.
  - Before the filter, `sandbox-run` applies a Landlock ruleset (the `landlock` crate, ABI 3 with best-effort downgrade). The process may read and write only its job folder under `FASTWA_SCRATCH_DIR`, read the ffmpeg binary, and read `/lib`, `/lib64`, `/usr/lib`, `/usr/lib64`, `/etc/ld.so.cache`, `/proc/self` and `/dev/urandom`. Every other open fails, so ffmpeg cannot read the worker's database, keys, spool or `/proc/<pid>/environ` of another process, whatever an input file asks it to open. The allow-list was written from the dynamic loader's needs, not from a trace of a conversion, so run the ignored tests in `tests/media/convert.rs` against the pinned ffmpeg once; a missing path shows as a failed conversion (`422`), not as a hole.
  - Landlock needs Linux 5.13 or later with `landlock` in the kernel's LSM list, and a container runtime whose seccomp profile allows the `landlock_*` calls. When it is missing, `sandbox-run` prints `landlock is not available` to its standard error, the conversion still runs under the seccomp filter and limits only, and the worker logs `landlock is not enabled in this kernel` at start when `/sys/kernel/security/lsm` is readable and lacks it. The gate container's kernel decides whether `tests/media/landlock.rs` enforces anything or only reports that it could not.
  - For an MP4, QuickTime or 3GP input ffmpeg gets `-enable_drefs 0`, so a `dref` box that points at another file is not followed. This is ffmpeg's default and is passed to keep it that way. Other demuxers have no such option.
  - Limits: 512 MB of address space, 120 seconds of CPU time, 128 MB for any file it writes, 64 open files, no core file, an empty environment. The worker also kills it after 120 seconds on the clock.
  - The input and output live in a folder under `FASTWA_SCRATCH_DIR`, removed when the conversion ends. The worker refuses to convert unless that folder is on a tmpfs, so the plaintext never reaches a disk. Run the container with `--tmpfs /scratch:size=128m,uid=10001,mode=0700`.
  - ffmpeg runs with `-protocol_whitelist file`, with the input format fixed to the one the first bytes name (MP4 family, Matroska and WebM, AVI), and one conversion runs at a time.
