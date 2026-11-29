# Records and drift — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Read the instruction file, README and every page under `docs/` against the code. The records are thorough and mostly current; the drift concentrates in three places: the plan and open-work pages that still read as a worklist, the design's build, memory and fairness sections, and runbooks (restore, logout, rollback) that promise more than the code or the spikes show. There is no history area, so the report home is `docs/history/audits/`.

## Findings

### K-01 — Restore is documented as safe, but the spike that would prove it is pending and names a key-reuse risk

- **Severity:** high · **Effort:** M · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `O5:docs/operations.md:restore-from-a-backup`
- **Evidence:** docs/operations.md:23-36, docs/spikes.md:24, docs/spikes.md:364-370, docs/design.md:160-162
- **Cost:** `operations.md:36` says sessions resume on their own after a restore and that missed messages are recovered through retry receipts. `spikes.md:24` lists S6 as `open`, with the live run `pending`. `spikes.md:364-370` warns that an hour-old restore rolls the Signal send counters back, so the restored session can reuse message keys that peers have already consumed, and peers then fail to decrypt. The backup is the only copy of the source of truth (Signal keys for up to 300 numbers per worker). The first time anyone finds out whether it works will be in an incident. The runbook does not say to check the first send after a restore.
- **Fix:** run S6 live. Until it passes, mark the restore section as unproven. Add a step after a restore: send one probe per restored session and check it on a phone. If S6 confirms the reuse, fast-forward the restored device's counters (as the crash path does) before the first send.
- **Guard:** S6's `PASS` line recorded in `docs/spikes.md`, and the monthly restore drill (design.md:162) written into `docs/drills.md` with its pass rule.
- **Also seen by:** operability.

### K-02 — Master-key rotation is promised by the design and built, but nothing can call it

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `T7:crates/fastwa-store/src/lib.rs:rotate_master_key`
- **Evidence:** crates/fastwa-store/src/lib.rs:148-152 (the only definition); crates/fastwa-store/src/crypto.rs:137-146 (`rewrap`); crates/fastwa-server/src/lib.rs:346-368 (router: no rotation route merged); crates/fastwa-server/src/unseal.rs:21-23 (the only master-key route); docs/design.md:424 (R21: "API key, master key and webhook key each rotate without downtime"); docs/plan.md:125-127; docs/operations.md:87 ("a master key that was replaced without rewrapping the store"). A search of `crates/` finds no caller of `rotate_master_key`; only `tests/store/sealed.rs:35,118` call it, crates/fastwa-store/src/lib.rs:148-152, docs/operations.md:87-89
- **Cost:** Each worker's master key wraps the data key that seals every session's Signal keys, the outbox, webhook HMAC keys and proxy credentials. Backups are kept for 7 days in Wavely's SeaweedFS (docs/design.md:160). If a master key leaks, from Wavely's `wa_servers` row or the unseal traffic, the operator cannot rewrap. The only remedy is a new volume and re-pairing every number (docs/operations.md:89). For Wavely that means about 300 sessions per worker. Structure found the same dead end from the code side: `rotate_master_key` has no caller outside `tests/store/sealed.rs`, and `docs/open-work.md` has no entry for it.
- **Fix:** Add `POST /api/v2/master-key/rotate` with body `{"masterKey","newMasterKey"}`. Keep it admin-only: it gets no `RULES` row. Check the current key with `load_or_create_data_key`, then call `rotate_master_key`, and audit-log the change as `master_key.rotate`. Document the route in `docs/api/keys.md`. Alternatively, correct design R21 and plan.md:127 to say that rotation is not offered.
- **Guard:** Add an HTTP test in `tests/security/` that rotates the key, restarts the store, shows the old key fails unseal with `403` and the new key opens it. Add a `docs_parity` row for the route.
- **Also seen by:** access, structure.

### K-03 — plan.md says nothing is built, and CLAUDE.md sends agents to it as a live worklist

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K3:docs/plan.md:status-line`
- **Evidence:** docs/plan.md:6 ("Status on 27 November 2026: nothing is built. The first task is 0.1."); CLAUDE.md:8 ("Plan: docs/plan.md. One task, one commit, in order."); CLAUDE.md:61 ("one per plan task"); docs/open-work.md:297-301 (phase 5 done, Gate 4 skipped, WAHA retired); git tags v0.1.0..v1.0.2; Wavely commit ebe1e6517 pins fastwa 1.0.2 by digest
- **Cost:** every phase through 5 is finished and in production, yet the instruction file's second link tells a fresh agent to work the plan in order from a page that says the first task is 0.1 "Workspace skeleton". An agent that obeys rebuilds or re-scaffolds working code; at best each session burns time re-deriving that the plan is closed. Post-plan work (the logout fix, scratch-space fix) has no task to commit "one per", so the commit rule is unsatisfiable as written.
- **Fix:** replace the status line with "Complete: phases 0-5 shipped; v1.0.0 tagged 2026-11-29. Kept as history." Change CLAUDE.md:8 to "History: docs/plan.md (complete)" and CLAUDE.md:61 to "Conventional Commits, one per change"; point new work at `docs/open-work.md`.
- **Guard:** a test in `tests/server/docs_parity.rs` (or a sibling) that fails when `docs/plan.md` contains "nothing is built" while `Cargo.toml` members exist; cheaper: drop the status sentence entirely.

### K-04 — No upgrade or rollback runbook, and the old image refuses a migrated store

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `O10:docs/operations.md:upgrades`
- **Evidence:** crates/fastwa-store/src/db.rs:41-55, crates/fastwa-store/src/db.rs:62-80, crates/fastwa-store/src/error.rs:8-9, crates/fastwa-server/src/main.rs:133-135, docs/operations.md:131-133, docs/design.md:412
- **Cost:** migrations run inside `Store::open` at every start, forward-only, and an older build refuses a newer store with `SchemaTooNew` and exits. The design's answer (R14: "rollback restores the snapshot on the previous image digest") exists only as a table row; `operations.md` has five runbooks and no upgrade or rollback one, only "take a snapshot first". The consumer's stack rolls back automatically (`failure_action: rollback`, `monitor: 45s` in Wavely's `deploy/wavely-stack.yml`), so any upgrade that migrates and then fails its health window swaps back to an image that cannot open the store: the worker crash-loops and every number on it is offline until someone restores a snapshot by hand. Migrations 0014 and 0015 also delete rows, so restoring is the only way back.
- **Fix:** write an "Upgrade a worker" runbook in `docs/operations.md`: snapshot with `GET /api/v2/backup`, note the schema version, deploy one worker, and the exact rollback (`fastwa restore` the snapshot on the previous digest). State in it and in `configuration.md` that an orchestrator's automatic rollback must be off for FastWA workers, or that a release with a migration says so in its notes.
- **Guard:** a test in `tests/store` that an older `SCHEMA_VERSION` refusing a newer store is the documented behaviour, plus the docs-parity test asserting operations.md has the upgrade section. Plus a heading check in `tests/server/docs_parity.rs` for the runbook, and a test that opens a store at `SCHEMA_VERSION + 1` and asserts the error names the found and supported versions.
- **Also seen by:** infrastructure, operability.

### K-05 — The bulk-logout runbook says logout leaves SCAN_QR_CODE; the code leaves STOPPED and the QR call answers 422

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K2:docs/operations.md:bulk-logouts-step-4`
- **Evidence:** docs/operations.md:100 ("Call `POST /api/sessions/{name}/logout`, which clears its keys and waits in `SCAN_QR_CODE`, then pair it again with `GET /api/{session}/auth/qr`"); crates/fastwa-core/src/sessions.rs:261-263 (a `LoggedOut` event settles FAILED and the loop returns, so the task ends); crates/fastwa-server/src/sessions.rs:203-205 (`is_live` is false for a finished task), 256-267 (`unlink` stops the session), 447-455 (relaunch only when `was_live`); crates/fastwa-core/src/sessions.rs:69 (FAILED + Stop = STOPPED); docs/api/sessions.md:173 ("A stopped session stays stopped"); docs/api/pairing.md:23 (`422` when the session is not `SCAN_QR_CODE`)
- **Cost:** the runbook for the incident with the most sessions at stake (an unlink or ban wave) sends the operator to a QR route that refuses with 422 for every affected session. Each one needs an extra `start` the page never mentions, during an incident.
- **Fix:** step 4 becomes "Call logout (the session ends `STOPPED`), then `POST /api/sessions/{name}/start`, then pair with `GET /api/{session}/auth/qr` or `request-code`."
- **Guard:** a test in `tests/sessions` that logs out a session whose loop ended with `LoggedOut` and asserts the status is `STOPPED`; it pins the behaviour the runbook must match.

### K-06 — design.md says a pending send is resent once after a crash; its own S8 row, the config default and the spike say it is not

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K5:docs/design.md:r4-resend`
- **Evidence:** docs/design.md:143 ("a row still pending after a crash is resent once under the same id"); docs/design.md:397 (R4, same claim); docs/design.md:378 (S8 fallback: "no automatic resend: a `pending` row turns `unknown` at restart"); docs/spikes.md:26 (S8 pending); docs/configuration.md:30 (default `false`, keep until S8 passes); crates/fastwa-server/src/config.rs:373 (default `"false"`)
- **Cost:** the binding design states both outcomes. Someone sizing Wavely's `wa-unconfirmed-resolve` or reading the delivery guarantee from the design believes crashed sends are retried; in production they become `unknown` and need an operator. The supersession by S8's fallback was never written into R4.
- **Fix:** rewrite design.md:143 and R4 to "marked `unknown` at restart; resent once under the same id only with `FASTWA_RESEND_PENDING=true`, off until spike S8 passes."
- **Guard:** none mechanical; add it to the review checklist that a spike outcome updates every design row that cites it.

### K-07 — The design names mechanisms the code does not have: send pacing, writer fairness, bounded queues and mimalloc

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K4:docs/design.md:memory-model-and-r15`
- **Evidence:** docs/design.md:225 ("per-session send pacing as a backstop to Wavely's dispatcher"): `TokenBucket` exists only in crates/fastwa-core/src/webhooks.rs and crates/fastwa-server/src/webhooks.rs:122, and no send path paces. docs/design.md:413 (R15: "the webhook sender and the writer serve sessions round-robin with a per-session token bucket"): the writer is a single FIFO `std::sync::mpsc::channel()` (crates/fastwa-store/src/writer.rs:26), unbounded, which docs/design.md:88 also contradicts. docs/design.md:89 (mimalloc with eager purging): the image uses glibc with `MALLOC_ARENA_MAX=2` (Dockerfile:47), and no crate depends on mimalloc, docs/design.md:89, Dockerfile:47, docs/operations.md:195
- **Cost:** an engineer, or Wavely, reads `design.md` as binding (CLAUDE.md names it so) and believes in a ban-risk backstop and writer fairness that do not exist. The missing send pacing means a bug or a burst in Wavely's dispatcher reaches WhatsApp unthrottled, and the account bears the ban risk (R28). One flooding session's inbound writes also queue ahead of every other session's in the writer. Records also holds the allocator line: `docs/design.md:89` prescribes mimalloc with eager page purging, the image runs glibc malloc with `MALLOC_ARENA_MAX=2` (`Dockerfile:47`) after the soak chose that, and a later 'align with design' change would add a dependency and invalidate the soak numbers. The pacing itself is filed as S-04.
- **Fix:** either build the send pacing (a per-session `TokenBucket` in `Messages::send`, which the crate already has), or record in `docs/design.md` that Wavely's dispatcher is the only pacer. Record the writer as FIFO, bounded by its awaiting callers, and the allocator choice with its soak evidence (docs/operations.md:195). Any part left unbuilt goes into `docs/open-work.md`.
- **Guard:** a `tests/server/docs_parity.rs`-style check is overbuilt here; a review item per design row is enough.
- **Also seen by:** scalability, system design, caching, cost.

### K-08 — design.md's build and CI section describes gates and files that do not exist

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K2:docs/design.md:build-ci`
- **Evidence:** docs/design.md:345 ("CI on every pull request: fmt, clippy, tests, `cargo deny`, `cargo audit`, a Docker build without push") vs .github/workflows/checks.yml:17-20 (no Docker build, no `cargo audit` step); docs/design.md:347 ("Nightly: the drills against the image built from main") vs .github/workflows/nightly.yml:9-40 (fuzz only); docs/design.md:313 lists `CHANGELOG.md` at the root, which does not exist; docs/design.md:322 test tree says "200-session soak" vs docs/design.md:16-18 and docs/operations.md:140 (300), .github/workflows/checks.yml:9-20, docs/design.md:343
- **Cost:** a reader trusts that a broken Dockerfile or a drill regression is caught on every PR or every night; neither is. The first signal of a Dockerfile break is a failed tag release (Trivy and push run only on `v*`). Dependencies found the same claim from the workflow side: `checks.yml` runs fmt, clippy, tests and `cargo deny` only, so a break in `Dockerfile`, `.dockerignore`, the cargo-chef recipe or the ffmpeg stage merges green and surfaces when a release tag is pushed. The ungated release itself is filed as I-02.
- **Fix:** either add the PR Docker build (`docker/build-push-action` with `push: false`) to checks.yml, or correct design.md:345-347 to what runs; drop `CHANGELOG.md` from the tree; say 300 at :322.
- **Guard:** `infra`-style CI parity is absent here; a test reading `.github/workflows/checks.yml` for a `build-push-action` step would hold the design claim.
- **Also seen by:** dependencies, infrastructure.

### K-09 — open-work.md lists closed work as open

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K3:docs/open-work.md:closed-entries`
- **Evidence:** - docs/open-work.md:169-171 (release workflow "has not run on GitHub", 1.25 needs "a pushed tag and a pull from a Wavely host") vs tags v0.1.0-v1.0.2 and Wavely commit ebe1e6517 pinning `ghcr.io/biwara-solution/fastwa@sha256:d23cf0d2...` in production, which only release.yml:59-75 pushes - docs/open-work.md:34-36 ("the adapter in task 1.8 must map a ban to that event") vs crates/fastwa-whatsapp/src/events.rs:44,199 (bans map to `LoggedOut(Banned)`) - docs/open-work.md:158-159 (ffmpeg "is added with task 2.5") vs docs/open-work.md:205 and Dockerfile:16 (the ffmpeg stage exists) - docs/open-work.md:84-88 (operator must delete a session's `pending_inbound` rows by hand before upgrading) vs docs/operations.md:136 (`0015_pending_inbound_stamp.sql` deletes them) and crates/fastwa-store/src/db.rs:22 - docs/open-work.md:144-145 ("other tasks that add a migration must renumber on merge") vs crates/fastwa-store/src/db.rs:7-23 (15 migrations in one array; the parallel-task merge is over)
- **Cost:** the page CLAUDE.md names as the deferred-work tracker reads as a worklist; five closed items invite re-work (a manual `pending_inbound` delete now races a migration that already ran) and bury the live gaps.
- **Fix:** delete the five entries; move the release one to "ran: v1.0.2".
- **Guard:** none mechanical; the open-work page needs a dated sweep at each release.

### K-10 — README and mcp.md tell operators to run image 0.1.0, the build whose logout cannot unlink a device

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `K8:readme.md:docker-run-tag`
- **Evidence:** README.md:20 (`ghcr.io/biwara-solution/fastwa:0.1.0`); docs/mcp.md:15 (same tag); docs/open-work.md:306-309 (v0.1.0 "whose logout stopped the client before the unlink request" left an unremovable linked device); git tags v1.0.0, v1.0.1, v1.0.2; .github/workflows/release.yml:26-30 (semver tags pushed)
- **Cost:** the 60-second start and the MCP recipe pull the one release known to strand linked devices on logout. Anyone following the README to evaluate FastWA gets the defect the canary hit, and the MCP `logout_session` tool inherits it.
- **Fix:** change both tags to `1.0.2` (or a `<version>` placeholder with a pointer to the releases list).
- **Guard:** a docs test that reads the newest `v*` tag is out of reach offline; instead make release.yml fail when `README.md` does not name the tag being released.
- **Also seen by:** infrastructure.

### K-11 — Session log lines carry no session name, and a session that fails, is banned or logs out writes no line

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `O2:crates/fastwa-server/src/sessions.rs:launch`
- **Evidence:** crates/fastwa-server/src/sessions.rs:223-227, crates/fastwa-server/src/sessions.rs:283, crates/fastwa-server/src/sessions.rs:304, crates/fastwa-server/src/sessions.rs:317, crates/fastwa-core/src/sessions.rs:311, docs/design.md:167, docs/design.md:229
- **Cost:** `design.md:167` says "Logs carry session name, message id and a hashed chat id". Every session warning ("session loop ended with an error", "session did not resume", "session did not stop cleanly") has only `%error`. On a worker with 300 sessions, the operator cannot tell which session the line is about. Transitions to `FAILED` with `banned`, `logged_out` or `client_outdated` write nothing, so the bulk-logout runbook (`operations.md:91-102`) has only the gauge and the API to work from.
- **Fix:** add `session = %name` to each of these lines, and log every transition into `FAILED` at `warn` with the `reason` (a bounded enum, no personal data).
- **Guard:** a test in `tests/sessions/` that captures the JSON subscriber's output and asserts that a `LoggedOut` event writes one line with `session` and `reason`.
- **Also seen by:** operability.

### K-12 — Failed sessions are not counted by reason, and the version-refusal alert the design promises does not exist

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** drift · **Status:** new
- **Fingerprint:** `O11:deploy/alerts.yml:client-outdated`
- **Evidence:** docs/design.md:407, crates/fastwa-core/src/port.rs:100-114, crates/fastwa-server/src/metrics.rs:105-108, deploy/alerts.yml:1-69, docs/operations.md:102
- **Cost:** design R9 answers "WhatsApp can retire a client version and fail every session at once" with "an alert when sessions fail with a version refusal, the client version set by config without a rebuild". `FailureReason::ClientOutdated` exists, but `/metrics` labels sessions by `status` only, no rule matches on a reason, and `config.rs` reads no client-version setting. The runbook's step 6 asks the operator to guess this cause from the absence of unlinks on phones. A retired version is the one failure that takes down all 600 sessions across both workers at once.
- **Fix:** emit `fastwa_sessions_failed{reason}` (11 bounded values) and `fastwa_session_failures_total{reason}`. Add `FastwaClientOutdated: sum(fastwa_sessions_failed{reason="client_outdated"}) > 0`. Either add the version setting or amend R9.
- **Guard:** a test that sends `Disconnected { reason: ClientOutdated }` through the fake protocol and asserts the labelled series on `/metrics`.
- **Also seen by:** operability.

## Noted, lower value

- docs/design.md:87 says whatsapp-rust is built with "messaging, media, presence and SQLite storage" features; Cargo.toml:49 enables `tokio-runtime`, `tokio-transport`, `ureq-client` and stores through `fastwa-store`, not the library's SQLite.

- docs/plan.md:51 ("until then crates carry `publish = false` and no licence file") while LICENSE exists; history once the plan is marked complete.

- README.md:51-71 omits `WAHA_API_KEY_FILE`, `FASTWA_MASTER_KEY_FILE`, `FASTWA_START_DEADLINE_SECONDS`, `FASTWA_MEDIA_DOWNLOAD_TIMEOUT_SECONDS`, `FASTWA_AUDIT_RETENTION_DAYS`; it defers to configuration.md, which has all 23 and matches crates/fastwa-server/src/config.rs:285-377.

- docs/design.md:18 and README.md:5 size a worker at 2 GiB / 300 sessions; production runs 384M (docs/open-work.md:300). Stated as a target, tracked as unmeasured.

- tests/server/docs_parity.rs:18-40 parses axum's `Debug` output of the router; an axum upgrade that changes the Debug format would fail the test loudly (assert `>= 40` routes), not silently, so it is fragile, not wrong.

- docs/design.md:339 "Wavely pins it by digest" holds (Wavely ebe1e6517), but design.md:337 says the base is `rust:1-slim`; Dockerfile:1 uses a pinned `cargo-chef` image on rust 1.99.1. Same intent, different name.

- `CLAUDE.md:19` says `fastwa-mcp` may import "an HTTP client only"; `crates/fastwa-mcp/Cargo.toml` depends on `axum` and `crates/fastwa-mcp/src/http.rs:3-8` serves `POST /mcp`, which `docs/design.md:285` chose. The rule is the stale side (see also G-04).

- `Cargo.toml:14` sets the workspace version `0.1.0` while the tags are `v1.0.0` to `v1.0.2`, so `fastwa-mcp` reports 0.1.0 inside image 1.0.2 (`crates/fastwa-mcp/src/rpc.rs:96`) and `crates/fastwa-server/src/shell.rs:15` keeps a second, hand-set `VERSION`. Kind defect, low.

- `docs/drills.md:108` and `docs/open-work.md:286-287` send readers to the canary `fastwa1`, which was retired on 2026-11-28 (`docs/open-work.md:306-309`, `docs/operations.md:140`).

- `docs/security.md:90` still asks for the ignored Landlock and ffmpeg tests to be run once; `docs/open-work.md:194-197` says they ran and passed on x86-64 on 2026-11-28, with arm64 still open.

- `docs/design.md:434` and `docs/plan.md:94-95` say the pinned whatsapp-rust is mirrored in the Biwara-Solution organisation; `Cargo.toml:49` and `Cargo.lock:2387-2390` use crates.io (Dependencies, low).

- `docs/security.md:52-55` says the session proxy and webhook key travel in `Redacted`; `crates/fastwa-server/src/webhooks.rs:60-64,289-292` and `crates/fastwa-whatsapp/src/proxy.rs:35-41` hold them as plain `String`s that are never wiped (Access, low).

- `docs/open-work.md:61` says the inbound hook writes the outbox batch and then the recent ids "in two commits"; `crates/fastwa-whatsapp/src/inbound.rs:158-182` commits once per message after the batch commit (see P-02).

- `docs/design.md:150` says a 2xx deletes the row; `crates/fastwa-store/src/outbox.rs:322-339` blanks the body and keeps the row for 7 days, which `docs/design.md:169` already says, so :150 is the stale line.

- `docs/design.md:250` says SIGTERM flushes the outbox and the key cache; `crates/fastwa-server/src/main.rs:222-229` stops sessions and aborts the sender without a drain, and the Signal LRU is write-through and needs no flush.

- `docs/design.md:84` says memory holds one LRU for Signal state; the library's own caches hold it too (tracked in `docs/open-work.md:96-98`, so the design page lags the tracked state).

- `docs/operations.md:133` says two migrations delete rows; `0010_key_mac.sql`, `0011_chat_hash.sql`, `0014_sends_by_key.sql` and `0015_pending_inbound_stamp.sql` do (`crates/fastwa-store/migrations/`).

- `docs/operations.md:183` names `crates/fastwa-server/src/sessions.rs` as the task that runs each session; that supervisor code is what A-02 moves.

- `docs/api/sessions.md:120` says delete "logs it out and removes it"; `crates/fastwa-server/src/sessions.rs:417-420` answers 200 after a failed logout and the keys stay (D-01).

- `docs/design.md:288` says MCP tool calls are logged with their request id; `crates/fastwa-mcp/src/rpc.rs:113-119` logs none (Operability).

## Probed and clean

- K2 configuration.md: all 23 variables, names and defaults checked against crates/fastwa-server/src/config.rs:20-377; shutdown 30 s + 10 s matches config.rs:17-18; allowlist rules match `WebhookAllow::parse/permits/permits_address`.

- K2 api/server.md: routes, `VERSION` "2026.11.0", `FEATURES`, load body fields and `/readyz` states match crates/fastwa-server/src/shell.rs:15-91.

- K2 media caps (4 running, 64 queued, 64 KB chunks, 8 KB part headers, 64 KB/s floor, 40 MP) match crates/fastwa-server/src/media.rs:30-31, multipart.rs:9-12, spool.rs:13, thumbnail.rs:7 and docs/api/media.md:113,152.

- K2 webhook retry schedule and 32 in flight: docs/api/webhooks.md:95-101 vs crates/fastwa-core/src/webhooks.rs:9-13; request timeout 10 s crates/fastwa-server/src/webhooks.rs:23.

- K2 api/sessions.md logout text (stopped stays stopped, 10 s wait, 502) matches sessions.rs:447-455 and protocol.rs:97-118,276-287.

- K6 relative links and `#anchor` links across README.md, docs/*.md, docs/api/*.md: all resolve (scripted check, GitHub slug rules).

- K7 tests/server/docs_parity.rs reads `## METHOD /path` headings including comma-joined and `###` headings (sessions import/export at docs/api/sessions.md:207-257); matches the pages' format.

- K8 CLAUDE.md gates (CLAUDE.md:47-52) equal checks.yml:17-20 and plan.md:14-19; toolchain pin rust-toolchain.toml 1.99.1 matches checks.yml:13 and Dockerfile:1.

- K1 CLAUDE.md "Only fastwa-whatsapp imports whatsapp-rust, only fastwa-store imports rusqlite": crate Cargo.toml files agree; fastwa-core has no fastwa path deps.

- K9 subjects: audit (docs/api/audit.md), sandbox (security.md), healthcheck (server.md), restore (operations.md), alerts (operations.md:56-67), drills (drills.md), MCP (mcp.md) each have a record.

## Not applicable

- K6 page cap, index membership, log: the repository states no page cap, no index and no log (brief profile); design.md at 452 lines and spikes.md at 519 break no stated rule.
