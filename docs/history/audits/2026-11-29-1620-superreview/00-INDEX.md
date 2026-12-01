# Technical debt — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Clearance

**not clear** at `98e1543`. This is the first sweep of the repository, so there is no ledger to settle against and no `converge` run; every condition of `convergence.md` section 5 is below with its evidence.

1. **Open rows at or above the floor (`medium`): 66, not met.** 3 `high` (P-01, D-01, K-01) and 63 `medium`. Nothing is `critical`.
2. **Open rows below the floor that are decided: none, not met.** 29 `low` rows are `open`; none is `accepted` or `tracked` yet.
3. **Saturation: not met.** One pass per domain ran; no domain was repeated, so each is `not saturated` (pass 1 added every finding).
4. **Gates: unproven.** `cargo fmt --all --check` passed; `cargo clippy` and `cargo test` are `not run` because they cannot compile on this Windows host (`landlock` and `seccompiler` are Linux-only, see G-03); `cargo deny` is `not run` because it fetches. None of these is a failing gate, so the condition is met in the letter and the repository's gate is still unrun here.
5. **In-flight paths: met.** The working tree was clean at the stamp; no finding is `in-flight`.

What blocks it, shortest work first: (a) the one-file `S` fixes in the top ten, which are R-01, R-02, E-01, R-03, T-01, O-01 and D-03 plus P-01; (b) the remaining `medium` `S` rows, most of them one test, one index or one edit; (c) D-01 and K-01, which take a migration or a live spike run; (d) a decision (`accept` or `tracked`) on each of the 29 `low` rows; (e) a `converge` pass after the fixes, on a host that can run the gate.

## Profile

- **Parts.** A Rust workspace: `fastwa-core` (domain, ports, use cases), `fastwa-store` (SQLite, sealing, outbox, ledger), `fastwa-whatsapp` (the protocol on whatsapp-rust), `fastwa-server` (axum, auth, webhooks, spool), `fastwa-mcp`, plus `tests/`, `fuzz/`, `spikes/`, `deploy/alerts.yml`, a Dockerfile.
- **Runtime.** A headless WhatsApp gateway: one binary holding many sessions, speaking the subset of WAHA's HTTP API that Wavely calls. One SQLite file per worker, one writer with group commit, four readers; Wavely runs two workers at 1.0 CPU and 384M, registered for 300 sessions each. No frontend.
- **Records read.** `CLAUDE.md`, `README.md`, and every page of `docs/` (`design`, `plan`, `open-work`, `operations`, `security`, `configuration`, `drills`, `mcp`, `spikes`, `api/*`). No vault index, no stated page cap (200 lines used), no history area, so the report home is `docs/history/audits/`; precedence between records and code is not stated, the code is what runs.
- **Guards counted.** Workspace lints, `docs_parity`, the scope isolation tests, the compat fixtures and the alert-series test exist; the rules held by habit are listed under *Missing guards*.
- **Gates.** `fmt` pass; `clippy`, `test`, `deny` not run (Appendix, Gates).
- **Exclusion set.** `docs/design.md`, `docs/security.md`, `deny.toml`, `clippy.toml` and every entry of `docs/open-work.md`: 23 candidates in the appendix as deliberate and 86 as already tracked.
- **Domains run.** 15 of 18. Not applicable: Frontend and Client delivery (no client, `CLAUDE.md:3-4`) and AI integration (no model or vector index; `fastwa-mcp` is an MCP server, not a model caller).
- **Targets.** `04-database-target.md` and `16-system-design-target.md` are written. `03-structure-target.md` is not: Structure filed none of A1 or A12 to A16, and the crate layout is the repository's own rule.
- **Verification.** Every `high` and the ten that lead the ranking were re-opened against the cited lines, and the compaction, `due`, recent-sweep and send-lookup statements were checked with `EXPLAIN QUERY PLAN`; outcomes and the severities that moved are in `00-APPENDIX.md`. 17 findings stay `plausible`, none of them in the top ten.
- **Reachability.** `README.md` has a docs list, so one line under it links this file.

## Top 10 next

1. [P-01](01-performance.md#p-01--outbox-compaction-runs-two-full-table-scans-on-the-single-writer-thread-every-minute) — the only finding that costs every minute at the planned load: two full scans on the single writer that every inbound acknowledgement queues behind, and one index plus an in-memory byte counter closes it (S).
2. [D-01](04-database.md#d-01--deleting-a-session-leaves-its-signal-keys-dead-letters-and-send-rows-behind) — deleting a session keeps its Signal keys and dead-letter bodies and blocks a later import of the same name; a defect with data left behind, ahead of every medium for that reason.
3. [K-01](13-records.md#k-01--restore-is-documented-as-safe-but-the-spike-that-would-prove-it-is-pending-and-names-a-key-reuse-risk) — the restore runbook says sessions resume safely while the repository's own spike says an hour-old restore can reuse message keys; it is the one recovery path with no second chance, and the settling run is the work.
4. [R-01](08-reliability.md#r-01--one-undecodable-outbox-row-stops-webhook-delivery-for-every-session) — one undecodable outbox row silently stops every webhook on the worker, and the fix is one file (S).
5. [R-02](08-reliability.md#r-02--a-send-that-whatsapp-accepted-is-answered-as-an-error-and-its-key-stays-pending-when-the-ledger-write-after-it-fails) — a send WhatsApp accepted is answered as an error when the ledger write fails, so a retry is refused as pending and an operator resends: duplicate messages for a one-file fix (S).
6. [E-01](09-events.md#e-01--outbox-commit-errors-in-the-session-loop-are-discarded) — the session loop discards its own outbox commit errors, so status and ack events vanish with no log while the store row says otherwise (S).
7. [R-03](08-reliability.md#r-03--each-inbound-media-message-spawns-its-own-download-task-with-no-ceiling) — each inbound media message spawns its own download with no ceiling, and a reconnect flood across 300 sessions is when it matters (S).
8. [T-01](10-access.md#t-01--the-lid-lookup-ignores-the-keys-recipient-list-so-a-recipient-limited-key-can-turn-any-lid-into-a-phone-number) — the LID route hands a recipient-limited key any LID's phone number, against `docs/security.md:13`; one check closes it, and it is named for `/security-review` (S).
9. [O-01](11-operability.md#o-01--creating-rotating-and-revoking-api-keys-writes-no-audit-row) — key creation, rotation and revocation write no audit row, so after a leak nobody can say who minted the key (S).
10. [D-03](04-database.md#d-03--the-recent-message-sweep-deletes-by-time-with-no-index-on-time) — the hourly recent-message sweep scans a whole index on the writer, and one index closes it; it ships with P-01 in the same migration (S).

## Counts

| Domain | Critical | High | Medium | Low | Debt | Defect | Drift |
|---|---|---|---|---|---|---|---|
| [Performance](01-performance.md) | 0 | 1 | 2 | 2 | 5 | 0 | 0 |
| [Scalability](02-scalability.md) | 0 | 0 | 4 | 1 | 5 | 0 | 0 |
| [Structure, SOLID and redundancy](03-structure.md) | 0 | 0 | 2 | 7 | 9 | 0 | 0 |
| [Database](04-database.md) | 0 | 1 | 3 | 5 | 8 | 1 | 0 |
| [Caching](05-caching.md) | 0 | 0 | 4 | 1 | 3 | 2 | 0 |
| [Infrastructure](06-infrastructure.md) | 0 | 0 | 4 | 0 | 4 | 0 | 0 |
| [Reliability and concurrency](08-reliability.md) | 0 | 0 | 7 | 1 | 6 | 2 | 0 |
| [Events, queues and realtime](09-events.md) | 0 | 0 | 3 | 1 | 3 | 1 | 0 |
| [Access, tenancy and secrets](10-access.md) | 0 | 0 | 4 | 3 | 6 | 1 | 0 |
| [Operability](11-operability.md) | 0 | 0 | 6 | 0 | 6 | 0 | 0 |
| [Tests and guards](12-tests.md) | 0 | 0 | 8 | 2 | 10 | 0 | 0 |
| [Records and drift](13-records.md) | 0 | 1 | 11 | 0 | 0 | 0 | 12 |
| [Dependencies and build](14-dependencies.md) | 0 | 0 | 1 | 5 | 6 | 0 | 0 |
| [System design](16-system-design.md) | 0 | 0 | 2 | 0 | 2 | 0 | 0 |
| [Cost](18-cost.md) | 0 | 0 | 2 | 1 | 3 | 0 | 0 |
| **Total (95)** | 0 | 3 | 63 | 29 | 76 | 7 | 12 |

Findings in the owning domain only; a cause two domains saw is counted once and names the other under *Also seen by*. Every `drift` finding sits under Records.

## Missing guards

Invariants that hold today with nothing keeping them held, each phrased as the test that should exist, with the finding it came from.

- `EXPLAIN QUERY PLAN` assertions against a seeded store for every recurring statement: `due`, outbox compaction, the recent sweep, the send-status lookup and the signal prefix delete (P-01, P-03, D-02, D-03, D-08). No file contains `EXPLAIN QUERY PLAN` today.
- A writer-job count per operation: one session transition, one inbound batch, one send (R-07, P-02).
- One wake of the webhook sender decrypts no more rows than it launches (P-03).
- One corrupt outbox row does not stop other sessions' delivery (R-01); a failed `retry_at` or `delivered` write does not resend without backoff (O-04); a failed outbox commit in the session loop surfaces (E-01).
- A deleted session leaves no row in any table with a `session` column, whatever `logout` returned (D-01, E-02); a dead letter older than its retention is swept (E-02).
- Inbound media downloads run at a bounded concurrency; a plain media send does not wait behind a running conversion; a conversion is admitted only with memory headroom (R-03, Y-01, Y-02).
- Reconnect backoff grows across connect-then-drop cycles (R-04); a send accepted by WhatsApp answers success when the ledger write fails (R-02); a hung library call answers within a deadline (R-05).
- One session cannot exhaust the key bucket or the media queue for another (S-02, S-04); `ReplayIn.ids` and `SeenIn.message_ids` are capped (S-01, S-05).
- The Signal cache: a concurrent fill never installs a value older than the last commit, a cancelled `apply` leaves cache and SQLite agreeing, write-mostly kinds cannot evict a cached `session` record, the budget and hit rate are exported (C-01 to C-04); `AuthState.failures` stays within `PEER_CAPACITY` (T-07).
- The release job starts the built image, depends on a green `checks` run, signs the digest it scanned, and every image and action in the workflows is digest-pinned (I-01 to I-03); the Dockerfile builds on every push (K-08).
- Every cargo invocation in `.github/workflows` carries `--locked`; `rust-version` matches `rust-toolchain.toml`; the fuzz targets and the `dhat-heap` feature compile on every pull request; the three toolchain strings agree (B-01, B-03, B-04, B-06).
- Every route has a scope row or is in a checked admin-only list, and every scope row names a live route (G-01); a recipient-limited key is refused on every route that names a chat, contact, phone or LID (T-01); a `sessions:write` key cannot point a proxy at loopback, link-local or metadata addresses (T-02); HTTP MCP mode refuses the admin key as its bearer (T-03).
- A route exists for every rotation `docs/design.md` R21 promises (K-02); every handler that changes keys, deletes a session or moves data writes an audit row inside the change's own write (O-01, O-06).
- A populated store at schema N-1 opens and keeps its rows; `MIGRATIONS` equals the file list; the SHA-256 of `0001` to `0015` is pinned (G-06).
- `classify` returns the expected `ProtocolError` for each library error variant and each wrapped chain (G-02).
- A source scan for comments and for `#[test]` inside `crates/` (G-05); `cargo metadata` or a `deny.toml` ban holds the per-crate import table (G-04); every secret-bearing field is `Redacted` or `Zeroizing` (T-05).
- A route-level log capture with a text, caption and QR value that contain no digits (G-07); v2 compat fixtures replayed from Wavely's client with a recorded source commit (G-08).
- `promtool check rules` and `promtool test rules` over `deploy/alerts.yml`, with a missing-series and a down-target case, and every alert carrying a runbook annotation that resolves in `docs/operations.md` (G-10, O-02, O-05).
- `/healthz` fails when the writer thread or the webhook sender has ended (O-03).
- A snapshot is no larger than its live pages (M-01); every test folder and file is registered in `tests/Cargo.toml` and its `main.rs` (a new file left out is silently never run).
- A logged-out session that is then logged out ends `STOPPED` (K-05); the release tag equals the workspace version and the tag named in `README.md` (K-10).
- No route module is called from `main.rs` or another route file except through named helpers, and no `AppState` field is assigned after construction (A-01, A-02).

## System design

From `16-system-design-target.md`; only `change` rows carry findings that cost today.

| Aspect | Today | Verdict | Findings |
|---|---|---|---|
| Style and cut | one binary plus a stateless MCP binary, five crates with import rules | fits | none |
| Data ownership | `fastwa-store` is the only SQLite opener; Wavely owns tenants and ledger | fits | none |
| Request chains | a media send is one synchronous chain and conversion holds a shared slot | change | Y-01 |
| Consistency | inbound outbox committed with Signal state before the receipt; pending row before a send | fits | noted: K-06, R-02 |
| Read and write paths | one writer, four readers, in-memory metric map | fits | none; P-01, P-02 and D-03 are statements, not the design |
| Scaling | by worker; the vertical ceiling is memory | change | Y-02, R-03 |
| Failure domains | one process per 300 sessions; ffmpeg and unbounded downloads share its cgroup | change | Y-01, Y-02, R-03 |
| Interfaces | v1 pinned by compat tests, v2 prefixed, features negotiated | fits | none; G-08 is a test gap |
| Integrations | outbox push, backup pull, unseal push | fits | none |
| Tenancy | Wavely's; per-session keys and buckets in the worker | fits | noted: S-04 |
| Trust | `X-Api-Key`, a closed scope table, a private overlay | fits | none; T-01 to T-03 are defects inside it |
| Records | thorough, with four mechanisms drifted | change | K-07, K-08, K-03 |

## Files

Targets first.

- [04-database-target.md](04-database-target.md) — target schema, index map and phased migration
- [04-database-target-2.md](04-database-target-2.md) — target schema, index map and phased migration
- [16-system-design-target.md](16-system-design-target.md) — design verdicts, target architecture and roadmap
- [00-APPENDIX.md](00-APPENDIX.md) — known and deliberate, already tracked, disproved, verification, gates, domains not run
- [00-RANKED.md](00-RANKED.md) — every finding in rank order
- [01-performance.md](01-performance.md) — Performance
- [02-scalability.md](02-scalability.md) — Scalability
- [03-structure.md](03-structure.md) — Structure, SOLID and redundancy
- [04-database.md](04-database.md) — Database
- [05-caching.md](05-caching.md) — Caching
- [06-infrastructure.md](06-infrastructure.md) — Infrastructure
- [08-reliability.md](08-reliability.md) — Reliability and concurrency
- [09-events.md](09-events.md) — Events, queues and realtime
- [10-access.md](10-access.md) — Access, tenancy and secrets
- [11-operability.md](11-operability.md) — Operability
- [12-tests.md](12-tests.md) — Tests and guards
- [13-records.md](13-records.md) — Records and drift
- [14-dependencies.md](14-dependencies.md) — Dependencies and build
- [16-system-design.md](16-system-design.md) — System design
- [18-cost.md](18-cost.md) — Cost
- Ledger (outside the tree): [superreview-ledger.md](../superreview-ledger.md)
