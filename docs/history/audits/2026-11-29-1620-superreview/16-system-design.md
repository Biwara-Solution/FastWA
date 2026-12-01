# System design — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Judged the design against one consumer, two workers of 300 sessions each, one author and one binary. The shape fits: a modular monolith with a durable outbox, a single SQLite writer per worker and scale-out by worker. The costs are in the media path, where a slow optional conversion holds shared slots and memory limits are sized for a container twice the size of the one deployed. The verdicts and target are in `16-system-design-target.md`.

## Findings

### Y-01 — Video conversion is serialised behind a mutex while it holds one of the four shared media slots

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `Y3:crates/fastwa-server/src/media.rs:MediaJobs::admit`
- **Evidence:** crates/fastwa-server/src/media.rs:76-89 (the slot is taken before the work and held to the end), crates/fastwa-server/src/media.rs:294-304 (`prepare` runs the conversion inside the slot), crates/fastwa-server/src/convert.rs:185,196,242 (one conversion at a time, waited for on a mutex), crates/fastwa-server/src/convert.rs:20 (120 s per conversion)
- **Cost:** the send answers only after spooling, conversion, upload and the WhatsApp ack, all in one synchronous request (depth 3: Wavely → worker → ffmpeg → WhatsApp). Four video sends that need conversion fill all four slots, and three of them wait on the mutex. An image or document send then waits behind them in the queue of 64, for up to 4 × 120 s. That is far past any sane HTTP timeout on Wavely's side. Each such timeout becomes an `unknown` that Wavely must settle through `/api/v2/sends/{key}`. A slow, optional feature thus holds up the critical send path.
- **Fix:** take the conversion turn before the media slot, or give conversion its own one-slot pool outside the 4 running jobs, so plain media never waits behind ffmpeg. Answer `429` with `Retry-After` when a conversion is already queued, instead of holding the request open.
- **Guard:** a test with a fake `Converter` that blocks; while it is busy, an image send must still complete.

### Y-02 — Conversion memory and scratch are fixed constants sized for a 2 GiB worker, and production runs 384M

- **Severity:** medium · **Effort:** M · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `Y7:crates/fastwa-server/src/sandbox.rs:MEMORY_BYTES`
- **Evidence:** crates/fastwa-server/src/sandbox.rs:14-16 (ffmpeg gets 512 MB of address space and may write 128 MB), docs/configuration.md:24 and docs/security.md:94 (`/scratch` is a 128 MB tmpfs, and tmpfs pages count against the container's cgroup), crates/fastwa-server/src/media.rs:30-31 (4 running media jobs, 64 queued), crates/fastwa-core/src/capacity.rs:6,38-41 (the only memory gate is 80% of the limit, checked when a job is admitted), crates/fastwa-server/src/media.rs:217-219 and 397-399, docs/design.md:18,197,241-243 (the budget assumes 2 GiB: "1 GB left for reconnect bursts"); the deployment is `limits: { memory: 384M }` for both workers (Wavely repo: deploy/wavely-stack.yml:351,401, registered for 300 sessions in each), crates/fastwa-server/src/convert.rs:180-197, crates/fastwa-server/src/resources.rs:38-45
- **Cost:** ffmpeg is a child process inside the worker's cgroup, so its memory and the tmpfs files count against the same 384M as the 300 sessions. One conversion can ask for 512 MB plus 128 MB of scratch inside a container that holds 384M. The 80% gate only looks at memory before admission, not at headroom for the job. If the kernel kills the `fastwa` process rather than ffmpeg, every session on the worker drops. The worker then restarts sealed and stays offline until Wavely's probe sends the master key (R5). The design's arithmetic (60 MB base, 300 × 3 MB, 64 MB LRU, 4 × 1 MB media) does not fit 384M at the registered 300 sessions. The per-session figure has still not been measured (docs/open-work.md:297-300). Cost reads the same budget: `docs/design.md:243` lists 60 MB base, 300 x 3 MB, a 64 MB key cache and 4 x 1 MB media buffers, with no line for a conversion, and `Capacity` admits sessions until `memory.current` minus reclaimable reaches 80% of `memory.max`. `docs/open-work.md:297-300` tracks the unmeasured per-session figure of the library caches, not the ffmpeg child and its tmpfs, which are the new part here.
- **Fix:** derive the per-job limits from the cgroup limit `LinuxStats` already reads. Admit a conversion only when `limit − used` covers the ffmpeg cap plus the scratch size, and answer `503` otherwise. Set ffmpeg's cap from that headroom instead of a fixed 512 MB. State the minimum container size per feature in `docs/configuration.md` (with and without conversion). Update `docs/design.md`'s memory budget to the size actually deployed.
- **Guard:** a capacity test that admits a conversion against a fake `ResourceStats` with a 384M limit and expects a refusal when headroom is short.
- **Settle:** run the ignored tests in `tests/media/convert.rs` inside `docker run --memory 384m --memory-swap 384m` with a 25 MB WebM while the worker holds sessions. Read `memory.events` `oom_kill` and see which pid died.
- **Also seen by:** cost, caching.

## Noted, lower value

- `Messages::recover` runs right after `sessions::resume` has only spawned the session loops (crates/fastwa-server/src/main.rs:181-186). With `FASTWA_RESEND_PENDING=true`, the resend meets `NotConnected`, which is stored as `Failed` (crates/fastwa-core/src/messages.rs:52-54). Wavely may then retry a message that did arrive before the crash. The flag is off by default and S8 is pending (docs/spikes.md:26), so the risk is latent.

- The v1 base64 media routes extract the whole JSON body (`ApiJson`) before `media_jobs.admit()` (crates/fastwa-server/src/media.rs:388-399). Their concurrency is therefore bounded by connections, not by the queue of 64. Wavely uses the streamed route (crates/fastwa-server/src/shell.rs:16), so only standalone callers hit it. Belongs to Scalability.

- Wavely maps one FastWA worker to each pool (`WA_BOOTSTRAP_FASTWA_POOLS`, Wavely repo: deploy/wavely-stack.yml:266-267). So docs/design.md:243 ("one crash never takes every number offline") does not hold per pool. This is Wavely's deployment, recorded here only as context for Y-02.

## Probed and clean

- Y1 — one deployable (`fastwa`) and one small stateless helper (`fastwa-mcp`) in one image, five crates with import rules (CLAUDE.md:14-23, Cargo.toml:4-11), one author, 142 commits all released together. A modular monolith fits one team and two workers.

- Y2 — `fastwa-store` alone opens SQLite (CLAUDE.md:22). `restore` writes only offline into a staging file (crates/fastwa-server/src/main.rs:85-94). MCP holds no state. Wavely owns tenants, the ledger and media, and FastWA owns sessions (docs/design.md:9). Each store has one writer.

- Y4 — inbound messages commit the outbox together with the Signal state before the ack (S1, the durability hook, crates/fastwa-whatsapp/src/inbound.rs:158-161). Outbound writes `pending` before the send, with an idempotency ledger scoped by key and session. A pending row becomes `unknown` at restart by default (crates/fastwa-core/src/messages.rs:238-257, crates/fastwa-server/src/config.rs:373).

- Y5 — no heavy read shapes. Metrics pending figures come from an in-memory map (docs/open-work.md:244-246), and the outbox is read 32 rows per session (crates/fastwa-server/src/webhooks.rs:193). No CQRS machinery.

- Y6 — the answer to more sessions is more workers, placed by Wavely. One SQLite writer with group commit (5 ms or 64 writes, crates/fastwa-store/src/writer.rs:12-13) covers 300 sessions at the soak's 20 inbound and 5 sends per second (docs/operations.md:142,158). The ceiling is memory: see Y-02.

- Y8 — v1 is WAHA's shape, pinned by `tests/compat`. v2 sits under its own prefix. Capability is negotiated through the `features` list in `/api/server/version` (crates/fastwa-server/src/shell.rs:16, docs/design.md:210). The envelope gained `sentAt` additively (R3).

- Y9 — webhooks are pushed from a durable outbox with retries and a dead-letter table. Backup is pulled by Wavely, and unseal is pushed by Wavely's probe. Each style fits its work.

- Y10 — the tenancy is Wavely's. FastWA isolates per session through scoped keys with session and recipient lists (crates/fastwa-server/src/scopes.rs, tests/security/isolation.rs), per-key token buckets, and per-session webhook buckets with round-robin (crates/fastwa-server/src/webhooks.rs:122,226-255).

- Y11 — trust is decided once at the edge: `X-Api-Key`, then the route table in `scopes.rs`, closed by default (docs/security.md:13). The network boundary is the private overlay, as documented (docs/design.md:214,231), and the deployment agrees (no published port; `FASTWA_WEBHOOK_ALLOW: channels:8090`).

- Y12 — `docs/design.md` carries a diagram, ownership, decisions D1–D7 and R1–R28, two days old. Its drift is filed as K-07.

## Not applicable

- none
