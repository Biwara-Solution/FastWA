# System design target — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Today

The system as it runs. Two workers of this shape run in production (Wavely's stack: 1.0 CPU and 384M each, registered for 300 sessions); `fastwa-mcp` is a second, stateless binary in the same image.

```mermaid
flowchart LR
  Wavely["Wavely backend and channels"]
  Agents["Agent hosts"]
  WA["WhatsApp servers"]
  subgraph Worker["fastwa worker, one per 300 sessions, 384M in production"]
    API["HTTP API, key check, scope table"]
    Loops["session loops"]
    Sender["webhook sender"]
    Store[("SQLite WAL, one writer, four readers")]
    Spool["encrypted spool"]
    FF["ffmpeg child, sandboxed"]
  end
  MCP["fastwa-mcp"]
  Wavely -->|sync send, session, media| API
  API -->|sync| Loops
  Loops -->|sync websocket| WA
  Loops -->|sync commit before receipt| Store
  Sender -->|reads| Store
  Sender -->|async signed webhook| Wavely
  Wavely -->|async hourly backup pull| API
  Wavely -->|sync unseal push| API
  API -->|sync| Spool
  Spool -->|sync| FF
  Agents -->|sync| MCP
  MCP -->|sync| API
```

- **fastwa worker** — owns WhatsApp sessions, their Signal keys, the outbox, the send ledger and the recent ids, in one SQLite file; the only writer of that file.

- **fastwa-mcp** — an MCP server over stdio or HTTP that calls the worker's API with a key; holds no state.

- **Wavely** — owns tenants, the conversation ledger and media; places each session on exactly one worker, pulls backups, unseals a restarted worker, receives webhooks.

- **WhatsApp** — a third party; each session holds one WebSocket, optionally through a per-session proxy.

## Verdicts

| aspect | today | verdict | findings |
|---|---|---|---|
| Style and cut | one Rust binary plus a stateless MCP binary, one image, five crates with import rules | fits | none; checked against the crate list, `CLAUDE.md` layout and `git log` (A1 clean) |
| Data ownership | `fastwa-store` is the only SQLite opener; Wavely owns tenants, ledger and media | fits | none; checked in `Cargo.toml` dependencies, `main.rs` restore, `docs/design.md:9` |
| Request chains | a media send is one synchronous chain through spool, ffmpeg and WhatsApp, and conversion holds a shared slot | change | [Y-01](16-system-design.md#y-01--video-conversion-is-serialised-behind-a-mutex-while-it-holds-one-of-the-four-shared-media-slots) |
| Consistency | inbound outbox committed with Signal state before the receipt; outbound `pending` row before the send | fits | noted: a resend flag that is off (K-06), and a ledger write that can fail after a send (R-02) |
| Read and write paths | one writer, four readers, in-memory metric map | fits | the writer is where P-01, P-02 and D-03 cost; the design is right, the statements are not |
| Scaling | horizontal by worker; the vertical ceiling is memory | change | Y-02, R-03 |
| Failure domains | one process per 300 sessions; ffmpeg and unbounded downloads share its cgroup | change | Y-01, Y-02, R-03 |
| Interfaces | v1 WAHA shape pinned by compat tests, v2 under its own prefix, features negotiated | fits | G-08 (v2 fixtures) is a test gap, not a design one |
| Integrations | outbox push, backup pull, unseal push | fits | none; each style matches its work |
| Tenancy | Wavely's; per-session keys, buckets and round-robin in the worker | fits | S-04 (send pacing) |
| Trust | `X-Api-Key` at the edge, a closed scope table, a private overlay | fits | T-01 to T-03 are defects inside a sound boundary |
| Records | `design.md` is thorough but names mechanisms the code lacks | change | K-07, K-08, K-03 |

Nothing is `overbuilt`: there is no broker, mesh, replica or cache tier in the system, and the target adds none.

## Target

The same system with the changes the verdicts call for. No new component is added; each change bounds or separates something that exists.

```mermaid
flowchart LR
  Wavely["Wavely backend and channels"]
  WA["WhatsApp servers"]
  subgraph Worker["fastwa worker, sized from its cgroup limit"]
    API["HTTP API, key check, scope table, per-session send buckets"]
    Loops["session loops"]
    Inbound["inbound download pool, one semaphore"]
    Sender["webhook sender"]
    Store[("SQLite WAL, one writer, four readers")]
    Media["media lane, four slots"]
    Convert["conversion lane, one slot, 429 when busy"]
    Gate["admission by cgroup headroom"]
  end
  Wavely -->|sync send, session, media| API
  API --> Media
  API --> Convert
  Convert --> Gate
  Loops -->|sync websocket| WA
  Loops --> Inbound
  Loops -->|sync commit before receipt| Store
  Sender -->|reads| Store
  Sender -->|async signed webhook| Wavely
```

- **Inbound download pool** — one worker-wide semaphore around `download_then_release`; a waiting download keeps its held row (R-03).

- **Conversion lane** — conversion takes its turn before a media slot, or owns a one-slot pool outside the four, and answers `429` with `Retry-After` when busy (Y-01).

- **Admission by headroom** — a conversion is admitted only when `limit - used` covers ffmpeg's cap and the scratch size, both derived from the cgroup limit `LinuxStats` already reads (Y-02).

- **Per-session send buckets** — or a record that Wavely's dispatcher is the only pacer (S-04, K-07).

- **Records** — `design.md` and `open-work.md` say what runs (K-07, K-08, K-09).

## Decisions

**Resource budget derived from the cgroup limit (Y-02)**

- Context and options: ffmpeg is a child inside the worker's cgroup with a 512 MiB address-space cap and a 128 MiB scratch tmpfs charged to the same limit; the design's budget assumes 2 GiB and production runs 384M (`docs/design.md:243`, Wavely stack). Options: leave it; raise the container to 2 GiB and stop; derive limits from the cgroup; move ffmpeg to its own service. Chosen: admission checks headroom per job kind and ffmpeg's cap follows it. Rejected: raising the container alone, because nothing in the code would stop the next undersized deployment; a separate service, which is overbuilt for one conversion at a time.
- Consequences: Better: a worker refuses a conversion it cannot hold instead of risking the process; the minimum container size per feature is written down. Harder: one more branch in admission and a capacity test per feature. Cost to run: none beyond the check.

**Bounded inbound downloads (R-03)**

- Context and options: Each fresh media message spawns its own download; after a reconnect the offline flood starts hundreds at once across 300 sessions. Options: leave it; per-session limits; one worker-wide semaphore. Chosen: one semaphore (about 8), the timeout starting when the permit is granted. Rejected: per-session limits alone, because 300 sessions times 1 is still 300.
- Consequences: Better: memory and TLS connections under a ceiling during the flood. Harder: a held row waits longer behind the semaphore, which already blocks its chat until the download ends. Cost: none.

**Separate conversion lane (Y-01)**

- Context and options: Video conversion holds one of four shared slots for up to 120 s behind a one-at-a-time mutex, so a plain image waits behind three queued conversions. Options: leave it; an asynchronous media job API; take the conversion turn first; a lane of its own. Chosen: a one-slot lane outside the four, `429` with `Retry-After` when busy. Rejected: an asynchronous job API, because Wavely's adapter and the WAHA contract expect a synchronous answer and `/api/v2/sends/{key}` already covers timeouts.
- Consequences: Better: image and document sends never wait on ffmpeg. Harder: a caller sees `429` for video during a burst and must retry. Cost: none.

**Design record reconciled (K-07)**

- Context and options: `design.md` is binding by `CLAUDE.md` and names per-session send pacing, a round-robin writer, bounded queues and mimalloc, none of which exist. Options: build all four; record what runs; build only pacing. Chosen: record what runs (writer FIFO bounded by its awaiting callers, glibc with `MALLOC_ARENA_MAX=2` and the soak evidence), and either build pacing or name Wavely's dispatcher as the only pacer; anything unbuilt goes to `open-work.md`.
- Consequences: Better: the next reader does not plan around a backstop that is absent. Harder: nothing. Cost: an edit.

## Roadmap

No schema change, so every phase rolls back by redeploying the previous image. Guard first in each: the test that fails today.

**Phase 1 — records and the two bounded paths (days)**

- Ships: K-07, K-03, K-08, K-09 as edits; R-03 (inbound semaphore) with its `tests/media/inbound.rs` counting test; Y-01 (conversion lane) with a blocking fake `Converter` test. Unblocks: phase 2 has a true budget table to extend. Verify: the new tests; a soak with a media burst. Rollback: previous image.

**Phase 2 — headroom admission (about a week)**

- Ships: Y-02 with a capacity test over a fake `ResourceStats` at 384M, the minimum-container table in `docs/configuration.md`, and the settle run (`tests/media/convert.rs` under `docker run --memory 384m --memory-swap 384m`, read `memory.events` `oom_kill`). Unblocks: sizing the production limit from data (`docs/open-work.md`, Phase 5). Verify: the refusal when headroom is short; no `oom_kill` in the settle run. Rollback: previous image.

**Phase 3 — pacing decision (a day or a week)**

- Ships: per-`(key, session)` send buckets in `crates/fastwa-server/src/auth.rs` (S-04) with a fairness test in `tests/security/`, or the record that Wavely paces. Verify: one session drained leaves another answering `201`. Rollback: previous image.

## Not changing

- Modular monolith with a durable outbox, one SQLite writer per worker and scale-out by worker: `fits` at one consumer, two workers and one author.
- A restart leaves the worker sealed until Wavely unseals it: chosen in R5 (`docs/design.md:398`).
- One SQLite file per worker, so a corrupt file stops all its sessions: chosen (`docs/design.md:159`) with the restore runbook; the runbook's own gaps are K-01 and K-04.
- Strict `deny_unknown_fields` on v2 bodies: chosen as strict schemas (`docs/design.md:223`).
- mTLS between Wavely and the workers: D6 (`docs/design.md:449`).
- A synchronous answer to a media send: kept; an asynchronous job API was rejected above.
