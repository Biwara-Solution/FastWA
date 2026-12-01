# Access, tenancy and secrets — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Tenant means a session; a scoped key's boundary is its scopes, session list and recipient list. The route table fails closed and the key cache is correct. The findings are narrower holes: a LID route outside the recipient check, an unchecked proxy target, an MCP bearer that is the upstream key, and backups that carry the admin key's hash.

## Findings

### T-01 — The LID lookup ignores the key's recipient list, so a recipient-limited key can turn any LID into a phone number

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** defect · **Status:** new
- **Fingerprint:** `T2:crates/fastwa-server/src/contacts.rs:lid`
- **Evidence:** crates/fastwa-server/src/scopes.rs:139 (rule `bound("contacts:read")`); crates/fastwa-server/src/scopes.rs:263-270 (the chats checked come only from the `chat` path param and the `chatId`/`phone`/`contactId` query fields, never from `{id}`); crates/fastwa-server/src/scopes.rs:287 (only the chats it named are checked); crates/fastwa-server/src/contacts.rs:73-88 (looks up the LID and returns `pn` with no recipient check); crates/fastwa-whatsapp/src/protocol.rs:447-462; docs/security.md:13 ("an empty recipient list reaches no chat").
- **Cost:** Recipient lists exist for MCP and agent keys, which read inbound text that an attacker can write (docs/design.md:425, R22). A key with `contacts:read` and `recipients: []` or `["62811…"]` can still map every LID the session has seen to that person's phone number. A phone number is the personal datum the CLAUDE.md logging rule protects. The key gets it back in a response body. This is a defect against `docs/security.md:13`. Exploitability is narrow (the caller must already hold a LID the session has seen), so it is ranked medium, and it is named for `/security-review`.
- **Fix:** In `lid`, when the caller is not admin, check `holds_chat(&caller, &phone)` on the looked-up counterpart. Answer `404`, the same as an unknown LID, when it fails. Better still, have `authorize` treat any `{id}` param on a `contacts:read` route as a chat it cannot check, and refuse a key whose recipients are not `*`.
- **Guard:** Add a recipient twin of `tests/security/isolation.rs`. Give a key `recipients: ["628000000001"]` and probe every guarded route that names a chat or contact with another number. Each must answer `403` or `404`. Today the isolation test only runs with `["*"]` (tests/security/isolation.rs:26).

### T-02 — A `sessions:write` key can point the session proxy at any host and port, with no allowlist and no internal-address check

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `T8:crates/fastwa-whatsapp/src/proxy.rs:ProxyEndpoint::parse`
- **Evidence:** crates/fastwa-server/src/scopes.rs:83 (`PUT /api/sessions/{name}` is open to `sessions:write`); crates/fastwa-server/src/sessions.rs:159-168 (checks only that the proxy is `host:port`); crates/fastwa-whatsapp/src/proxy.rs:44-74 (any host and port is accepted); crates/fastwa-whatsapp/src/proxy.rs:101-113 (dials it and sends a CONNECT or SOCKS5 handshake, with the supplied credentials); docs/api/sessions.md:38 (`proxy_unreachable` shows on the session); compare crates/fastwa-server/src/config.rs:64-73,108-117 and crates/fastwa-server/src/webhooks.rs:36-58, which apply both checks to webhooks; docs/design.md:224 lists the proxy as an outbound call.
- **Cost:** A scoped key can make the worker dial any address on the `wa-workers` overlay or a metadata address, and retry it with backoff. The session's `FAILED`/`proxy_unreachable` status against a working session then tells the key which internal ports answer. Webhooks close exactly this hole, but proxies leave it open. It also costs the key's own session its connection.
- **Fix:** Run proxy hosts through a `FASTWA_PROXY_ALLOW` list. Alternatively, reuse `WebhookAllow::permits_address` in the proxy dialer to refuse loopback, link-local and metadata addresses unless an entry names them. Or make the proxy field admin-only by refusing `config.proxy` from a non-admin caller in `update`.
- **Guard:** Add a test in `tests/security/scopes.rs` that a `sessions:write` key setting `proxy.server` to `127.0.0.1:5432` or `169.254.169.254:80` gets `422`.

### T-03 — The MCP HTTP transport's bearer is the upstream FastWA key

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `T3:crates/fastwa-mcp/src/http.rs:router`
- **Evidence:** crates/fastwa-mcp/src/http.rs:37-43,67-72 (the bearer is compared with `config.api_key`); crates/fastwa-mcp/src/config.rs:134 (the same `FASTWA_API_KEY` is sent upstream as `X-Api-Key`); docs/mcp.md:26 ("The HTTP transport also takes it as the bearer token"); docs/mcp.md:27-28 (`FASTWA_MCP_SCOPES` and `FASTWA_MCP_ALLOWED_RECIPIENTS` "narrow the key", and the docs suggest setting the recipient list together with the worker key).
- **Cost:** Any HTTP MCP client must hold the FastWA key itself. With network reach to the worker, the client can call FastWA directly with every scope and recipient the key has, bypassing the MCP-side lists. If the operator follows docs/mcp.md:28 and uses the worker key, that is admin access to the whole worker.
- **Fix:** Give the HTTP transport its own bearer, `FASTWA_MCP_BEARER`, required in `http` mode and refused when it equals `FASTWA_API_KEY`. Alternatively, state in docs/mcp.md that the HTTP transport needs a scoped key, and refuse to start `http` mode when `GET /api/v2/keys/self` answers `{"admin": true}`.
- **Guard:** Add a `tests/mcp` config test: `http` mode fails to start without a separate bearer, or with the admin key.

### T-04 — Every backup carries the admin key's Argon2id hash, and the worker accepts an admin key of any length at start

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `T7:crates/fastwa-server/src/config.rs:secret`
- **Evidence:** crates/fastwa-store/src/backup.rs:16-19,67-81 (the snapshot is the whole database, `api_keys` and `meta` included); crates/fastwa-store/src/keys.rs:175-193 (the admin row stores a salted Argon2id hash with default parameters); crates/fastwa-server/src/config.rs:236-262,288-305 (`WAHA_API_KEY` needs only to be non-empty); crates/fastwa-server/src/keys.rs:18,157 (rotation alone enforces 32 to 256 characters); docs/security.md:10 ("The admin key can be low-entropy").
- **Cost:** A `backup:export` key holder, or anyone who can read Wavely's SeaweedFS backup bucket for its 7-day retention, can guess the admin key offline against Argon2id at m=19 MiB, t=2. The admin key reaches every route and the unseal route. The design says it is low-entropy by design, and start does not stop a short one.
- **Fix:** Refuse a `WAHA_API_KEY` shorter than 32 characters at start, matching `REPLACEMENT_LENGTH`. Alternatively, null the `api_keys` hash columns in the staged snapshot before streaming it. A restore already re-bootstraps the admin row at start.
- **Guard:** Add a config test that a 31-character `WAHA_API_KEY` is refused. Add a backup test that the snapshot's `api_keys` row for `admin` holds no hash.
- **Settle:** Read the length of the key Wavely generates for `WAHA_API_KEY` in `wavely-be` `gateway/secrets.go`. A key of 32 or more random characters makes this low.

### T-05 — `fastwa-mcp`'s `Config` derives `Debug` over the plain-text API key

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `T6:crates/fastwa-mcp/src/config.rs:Config`
- **Evidence:** crates/fastwa-mcp/src/config.rs:14-24 (`#[derive(Clone, Debug)]`, `api_key: String`); compare crates/fastwa-core/src/port.rs:31-35 (`Redacted`'s Debug prints `Redacted(..)`).
- **Cost:** Nothing prints it today; a search finds no `?config` in either binary. One `tracing::debug!(?config)` would put the worker key, possibly the admin key, into the agent host's logs. The MCP binary's logs are not covered by the worker's redaction writer.
- **Fix:** Store `api_key: Redacted`, which `fastwa-mcp` may not import from `fastwa-core` under its layout rule. Alternatively, write a manual `Debug` that elides it, or hold it in `zeroize::Zeroizing<String>` behind a newtype.
- **Guard:** Add a test in `tests/mcp` that `format!("{config:?}")` does not contain the key.

### T-06 — The backup route has no concurrency cap: each call stages a full copy of the database on `/data`

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `T9:crates/fastwa-server/src/backup.rs:export`
- **Evidence:** crates/fastwa-server/src/backup.rs:21-37 (no semaphore); crates/fastwa-store/src/backup.rs:67-81 (each call writes `<db>.snapshot-<random>` beside the store); crates/fastwa-server/src/auth.rs:135-151 (the only limit is the per-key token bucket, 200 burst by default).
- **Cost:** A burst of backup calls with one `backup:export` key, or a retry storm in `cmd/channels`, stages N copies of the database at once. That trips the disk high-water mark and stops new sessions and media (docs/open-work.md:328-330 tracks one copy, not N).
- **Fix:** Hold a `Semaphore::new(1)` in `AppState` for `export`. Answer `409` or `429` with `Retry-After` while a snapshot streams.
- **Guard:** Add a test that a second concurrent `GET /api/v2/backup` is refused while the first streams.

### T-07 — The failed-key map keeps growing past `PEER_CAPACITY` while every entry is inside its window

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `T9:crates/fastwa-server/src/auth.rs:AuthState::record_failure`
- **Evidence:** crates/fastwa-server/src/auth.rs:117-133 (`retain` drops only expired entries, then inserts regardless); compare crates/fastwa-server/src/auth.rs:94-99 (`remember` refuses to insert past its cap).
- **Cost:** The map is reachable without a key. On a private overlay the peer addresses are few, so the cost is bounded by who can reach the port. Behind a misconfigured publish, an IPv6 sweep grows the map by one entry per address per minute, without bound. Caching found the same map: `PEER_CAPACITY` (4096) is not a cap while every entry is inside its 60 s window.
- **Fix:** After the `retain`, skip the insert when `failures.len() >= PEER_CAPACITY`, as `remember` does. Count the drop in a metric.
- **Guard:** Add a unit test in `tests/server` that 5,000 distinct peers leave the map at 4,096 or fewer entries.
- **Also seen by:** caching.

## Noted, lower value

- Audit covers only backup and session moves: key create, revoke and rotate, unseal and webhook-key rotation write no audit row. crates/fastwa-server/src/keys.rs:76-197, crates/fastwa-server/src/unseal.rs:25-41; audit calls exist only in crates/fastwa-server/src/backup.rs:25 and crates/fastwa-server/src/moves.rs:83-86.

- Scoped keys never expire; there is no `expiresAt`. crates/fastwa-store/src/keys.rs:31-39.

- `authorize` reads and parses a bound route's body as `serde_json::Value` before the handler's 32-level depth check. serde_json's own recursion limit bounds it, but the depth rule runs only after `authorize`. crates/fastwa-server/src/scopes.rs:272-281, crates/fastwa-server/src/json.rs:51.

- The log redactor catches hex and digit runs only. An admin key of other characters, such as base64, is not caught if a future line ever carries it. This is defence in depth. crates/fastwa-server/src/logging.rs:7-9,45-69.

- `send_legacy` buffers and parses the whole base64 body, up to `max_media_bytes`, before it checks the key's session and recipient. crates/fastwa-server/src/media.rs:378-386.

## Probed and clean

- T1: sessions are the tenant. `GET /api/sessions` filters by the caller's session list (crates/fastwa-server/src/sessions.rs:367). `GET /api/v2/sends/{key}` filters by key id and session (crates/fastwa-server/src/sending.rs:173-180). `GET /api/files/{token}` filters by session and keyed chat hash (crates/fastwa-server/src/files.rs:222-233). The hash label matches its writer (crates/fastwa-store/src/files.rs:50-56). Dead letters, audit, keys and moves are admin-only because they have no `RULES` row.

- T3: the route table fails closed. With no rule, or no `MatchedPath`, a scoped key gets `403` (crates/fastwa-server/src/scopes.rs:233-241). `tests/security/isolation.rs:13-58` builds its probes from the router.

- T4: the MCP tool scopes mirror the server's `SCOPES`, and tests/mcp/tools.rs:469-481 builds its rig from `fastwa_server::scopes::SCOPES`.

- T5: revoke and rotate forget the cached digest at once, and the generation counter stops a slow check from re-caching (crates/fastwa-server/src/auth.rs:86-108). Nothing is cached during an overlap. An expired overlap is filtered on every check (crates/fastwa-store/src/keys.rs:231-251).

- T6: errors map to fixed text, and store, spool and convert errors are logged then answered `internal error` (crates/fastwa-server/src/error.rs:199-226). The request log uses the route template, not the path (crates/fastwa-server/src/request_id.rs:44-60). `Redacted` hides itself in Debug and zeroizes on drop (crates/fastwa-core/src/port.rs:31-49). Secrets are never returned: the stored config drops the HMAC key and the proxy (crates/fastwa-server/src/sessions.rs:152-171).

- T7: secret columns use AES-256-GCM with the column and row id as AAD (crates/fastwa-store/src/crypto.rs:39-74,148-176). A missing wrapped key next to sealed rows refuses to mint a new one (crates/fastwa-store/src/crypto.rs:102-106). Scoped keys store only an HMAC of a 256-bit secret (crates/fastwa-store/src/keys.rs:138-173).

- T8: the JSON cap and depth are enforced (crates/fastwa-server/src/json.rs:40-67, crates/fastwa-server/src/lib.rs:365). `file.url` is never fetched (crates/fastwa-server/src/media.rs:387-393). The webhook resolver drops loopback, link-local and metadata addresses and connects only to the checked addresses, with no redirects or environment proxy (crates/fastwa-server/src/webhooks.rs:36-58,135-149).

- T10: there is no operator and tenant split beyond admin versus scoped. Every admin route lacks a `RULES` row and so answers only to `*` (crates/fastwa-server/src/scopes.rs:71-150,230).

- T11: the only browser-reachable bodies are files, served as `attachment` with `nosniff` (crates/fastwa-server/src/files.rs:245-251), and the QR, served `no-store` (crates/fastwa-server/src/pairing.rs:47). The MCP HTTP transport checks `Origin` (crates/fastwa-mcp/src/http.rs:22-35). There are no cookies and no CORS layer.

- T12: SQL is parameterised and the `format!` inserts only constants (crates/fastwa-store/src/keys.rs:211-212,262-263). ffmpeg is started with an argument vector, not a shell (crates/fastwa-server/src/convert.rs:209-219). The MCP media path is canonicalised and prefix-checked (crates/fastwa-mcp/src/tools.rs:586-591). Session names are pattern-checked before any lookup (crates/fastwa-server/src/access.rs:57-58).

- T9: there is a per-peer failure limit and a per-key token bucket (crates/fastwa-server/src/auth.rs:110-151,175-200). The peer address comes from `ConnectInfo` (crates/fastwa-server/src/serve.rs:19).

## Not applicable

- T2 branch and team sub-scopes: a key's scopes are sessions and recipients only; there are no nested sub-tenants.
