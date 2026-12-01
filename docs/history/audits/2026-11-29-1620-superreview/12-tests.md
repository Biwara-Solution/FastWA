# Tests and guards — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed which of the repository's written rules and contracts have a test or lint behind them. Route and scope guards, the docs parity test and the compat fixtures are good; the gaps are the rules held by habit (import boundaries, no comments, log redaction), the contract Wavely depends on most (v2 routes), a populated-store upgrade, and a gate that cannot run on the development OS.

## Findings

### G-01 — The scope sweep cannot tell "admin only on purpose" from "no row yet", and its admin list skips three route families

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G2:tests/security/scopes.rs:ADMIN_ONLY`
- **Evidence:** `tests/security/scopes.rs:18` (`["/api/v2/unseal", "/api/v2/keys", "webhook-key", "/export"]`), `tests/security/scopes.rs:21-50`; `crates/fastwa-server/src/scopes.rs:71-151` (private table, no test reads it whole); `crates/fastwa-server/src/moves.rs:45-50` (`/api/v2/sessions/import`); `crates/fastwa-server/src/dead_letters.rs` routes `/api/v2/webhooks/dead` and `/api/v2/webhooks/dead/replay`; `crates/fastwa-server/src/audit.rs` `/api/v2/audit`. A grep of `tests/` finds no scoped-key refusal for dead letters or import; audit has one (`tests/audit/listing.rs:67-80`, three scopes only).
- **Cost:** The sweep asserts "at most one scope per route" and that listed admin routes get none. A route outside the four substrings that someone gives a `RULES` row, for example `import` under `sessions:write` or `dead/replay` under `messages:send`, passes both sweeps (one scope each). Import writes a session's key material; replay re-sends held events. Default-deny (no row, 403) is what protects them today, and nothing asserts it. A `RULES` row for a renamed path is dead and nothing notices (rot).
- **Fix:** Export the table, or add a test that walks `route_paths` and requires every route to be exactly one of: has a `rule_for` row, or is named in an explicit admin-only list that is checked to be 403 for every scope key; and that every `RULES` row names a live route.
- **Guard:** that test is the guard.

### G-02 — The mapping from library errors to "not connected", "refused" and "failed" has no test

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G4:crates/fastwa-whatsapp/src/protocol.rs:classify`
- **Evidence:** `crates/fastwa-whatsapp/src/protocol.rs:56-74` (private fns, walk the error chain and downcast `IqError`, `ClientError`, `SendError`); `tests/sessions/protocol_contract.rs:61-66` (the only real-adapter send run is `#[ignore]`); `tests/sessions/protocol_contract.rs:69-76` covers only the pre-start `NotConnected`, which does not go through `classify`. Every send test uses `FakeProtocol`, which returns a `ProtocolError` directly.
- **Cost:** This function decides whether a send is stored `failed` with a code (the caller may retry) or `unknown` (the caller must not), per `docs/open-work.md` on `NotConnected`. A library upgrade that renames or wraps a variant makes `downcast_ref` miss silently and every refusal becomes `Failed("request failed")`; the suite stays green. `whatsapp-rust` is pinned `=0.7.0`, so each bump is a manual review with no test.
- **Fix:** make the function reachable from `tests/` (a `pub` item of the adapter, as `map_event` already is) and table-test each library variant and a wrapped chain against the expected `ProtocolError`.
- **Guard:** that table test.

### G-03 — The gate cannot run on the dev OS and the "gate container" is defined nowhere

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G8:claude.md:gates`
- **Evidence:** `crates/fastwa-server/Cargo.toml:37-38` (`seccompiler`, `landlock` unconditional), `tests/security/process.rs:6-13` and `tests/capacity/linux_stats.rs` (Linux calls); `docs/open-work.md:191,197,271`, `docs/operations.md:142`, `docs/drills.md:51` all say "the gate container", with no Dockerfile, script, compose file or README step that creates it; `.git/hooks` holds no hook.
- **Cost:** On this machine `cargo clippy` and `cargo test` do not compile, so the four gates run only in CI after a push, or in an undocumented container. CLAUDE.md says they run before commits and lists no OS. The sweep met this: `cargo clippy` and `cargo test` did not compile on the Windows host (`landlock` 0.4.8 and `seccompiler` need Linux `libc` items such as `prctl`), so only `cargo fmt --all --check` ran.
- **Fix:** add a `gate` target (a Dockerfile stage or a `docker run` line using the pinned `rust:1.99.1` image, with the repo mounted and `target` on a volume) to CLAUDE.md Gates and README, and say Linux is required; optionally a pre-push hook that calls it.
- **Guard:** CI already runs the same four commands; the doc line plus the script is the guard.

### G-04 — The crate import rules have no guard

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G1:deny.toml:bans`
- **Evidence:** CLAUDE.md Layout table ("`fastwa-core` imports nothing of ours", "only `fastwa-whatsapp` imports whatsapp-rust", "only `fastwa-store` imports rusqlite", "`fastwa-mcp` an HTTP client only"); `deny.toml:30-35` bans features only, no `deny` entry with `wrappers`; `crates/fastwa-mcp/Cargo.toml` depends on `axum`, `crates/fastwa-mcp/src/http.rs:3-7` serves with it (the rule says client only; `docs/mcp.md` describes the HTTP transport).
- **Cost:** Today the dependency graph matches for core, store, whatsapp and server. Nothing stops `fastwa-server` adding `rusqlite`, or `fastwa-core` importing `fastwa-store` (a `cargo` compile succeeds), and the rule text has already drifted from the mcp crate. CLAUDE.md's `fastwa-mcp` row ('an HTTP client only') already disagrees with the crate, which serves HTTP through `axum`; that drift is noted under Records.
- **Fix:** `deny.toml` `[[bans.deny]]` for `rusqlite` and `whatsapp-rust`/`wacore` with `wrappers`, or a `tests/` test over `cargo metadata` that holds each crate's path dependencies to the table; correct the mcp row to "an HTTP client and axum for its own HTTP transport".
- **Guard:** the ban or the metadata test.

### G-05 — The no-comments rule has no guard

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G1:claude.md:no-comments`
- **Evidence:** CLAUDE.md "No comments in source"; `crates/`, `tests/`, `fuzz/`, `spikes/` hold no `//`, `///` or `/*` comment line today (searched); no test, clippy lint or CI step reads comments; `rustfmt.toml` does not touch them.
- **Cost:** The rule is checkable by a scan and is held only by the agent's habit; the first slip is invisible to the gates.
- **Fix:** a test in `tests/` that walks every `.rs` file outside `target/`, strips string literals, and fails on `//`, `/*`. Add the same scan for `#[cfg(test)]` and `#[test]` under `crates/` (tests-only-in-`tests/`, currently clean).
- **Guard:** that test.

### G-06 — Nothing upgrades a populated store from an older schema

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G4:crates/fastwa-store/src/db.rs:migrate`
- **Evidence:** `crates/fastwa-store/src/db.rs:7-25,62-80`; `tests/store/open.rs:17-31` (fresh file, reopen, newer schema refused; the version check compares with `SCHEMA_VERSION`, which is the array length); migrations that act on rows: `0010_key_mac.sql` (deletes every key but admin), `0011_chat_hash.sql` (drops outbox and dead_letters), `0014_sends_by_key.sql` (drops the idempotency ledger), `0015_pending_inbound_stamp.sql` (deletes pending_inbound rows).
- **Cost:** Production workers run these at start (design R14: forward-only, snapshot first). The next migration, which will meet real rows, has no test shape to copy: none opens a file at version N-1 with keys, outbox rows, sends and sealed signal state, migrates it, and reads the rows back. A migration that corrupts a sealed column or drops a table by mistake would pass the whole suite. The data loss in those migrations is a recorded choice (`docs/operations.md:133`), not a finding.
- **Fix:** a test that builds a store at each of a few older `user_version`s from the SQL files (apply the first k files, insert rows), opens with `Store::open`, and asserts the surviving rows read back; a test that the `MIGRATIONS` array equals the sorted file list.
- **Guard:** those two tests.

### G-07 — The log guard checks digits and long hex, not the other things the rule forbids

- **Severity:** medium · **Effort:** M · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `G2:crates/fastwa-server/src/logging.rs:redact`
- **Evidence:** `crates/fastwa-server/src/logging.rs:5-8,45-70` (digit runs of 8 or more, split chains of 10 digits, hex runs of 32 or more); `tests/server/shell.rs:66-100` (one phone number, one hex key); the MCP binary has a field-level test (`tests/mcp/logs.rs:45-69`) but the server has none that exercises a real failing request; 40 `tracing::*!(%error, ...)` sites interpolate an error's `Display` (for example `crates/fastwa-server/src/error.rs:70`, `crates/fastwa-server/src/sessions.rs:226,283`).
- **Cost:** CLAUDE.md forbids message text, caption, QR value, key and token in logs. A QR string (`2@...,base64,...`), a caption, a base64 token or a short non-hex secret in an error's `Display` passes the redactor unchanged. No violation found; the redactor is a backstop and the invariant itself is held only by review.
- **Fix:** drive a failing send, a bad webhook URL and a QR request through `serve` with `LevelFilter::DEBUG` and the capture writer, with a text, caption and QR value that contain no digits, and assert none appear.
- **Guard:** that route-level test.
- **Settle:** read the `Display` of each `thiserror` enum that reaches a `%error` site for payload text; none was opened here.

### G-08 — Wavely's v2 contract has no compat fixture, and the copied fixtures have no drift check

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G3:tests/compat/fixtures:v2`
- **Evidence:** `tests/compat/fixtures/http/` (v1 WAHA shapes only; nothing for `/api/v2/backup`, `/api/v2/send/media`, `/api/v2/sends/{key}`, `/api/v2/server/load`, `/api/v2/unseal`, `/api/v2/sessions/import` or export); `Wavely repo: wavely-be/internal/adapter/waha` calls all of them (`"/api/v2/backup"`, `"/api/v2/send/media"`, `"/api/v2/sends/"`, `"/api/v2/server/load"`, `"/api/v2/unseal"`, `"/api/v2/sessions/import"`); the Go tests there are hand-written, no shared fixture file; `docs/open-work.md` tracks only the WAHA-only answers and the media request shapes.
- **Cost:** CLAUDE.md says compat "must stay byte-compatible" with Wavely's adapter fixtures. For the routes FastWA invented, the part Wavely depends on most, each side tests its own copy: a renamed JSON field in `GET /api/v2/sends/{key}` passes `tests/sending/idempotency.rs` here and the Go decoder tests there.
- **Fix:** write one fixture per v2 route from the Go client's expected bodies, replay them through the same `tests/compat` runner, and record the Wavely commit each set was copied from in the fixture folder's name or a `source` field the loader asserts.
- **Guard:** the replay plus the `source` assertion.

### G-09 — FakeOutbox and FakeSessionStore skip what the real store enforces, and nothing holds them to it

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G5:tests/support/fakes.rs:FakeOutbox`
- **Evidence:** `tests/support/fakes.rs:633-679` (`commit` appends without a unique `(session, event_id)`, `commit_held` drops the held flag, `due` ignores chat order), against `crates/fastwa-store/migrations/0004_outbox.sql` (`UNIQUE (session, event_id)`) and `crates/fastwa-store/src/outbox.rs` (held rows); users `tests/webhooks/inbound.rs:414-425` (`a_release_that_fails_is_tried_again` asserts `released().len() == 2`), `tests/webhooks/envelopes.rs:176-177,280-281`.
- **Cost:** The release-retry test passes whether or not rows were held, and a duplicate event key passes through the fake that the real outbox would refuse. Blast radius is small: most outbox tests (`tests/webhooks/inbound.rs`, `tests/store/`) use the real `Store`.
- **Fix:** replace the `FakeOutbox` uses with the real `Store` as the neighbouring tests do, or run one shared contract test against both. Delete `FakeIdempotency`, `FakeSpool`, `FakeConverter`, which no test outside `fakes.rs` uses.
- **Guard:** the shared contract test.

### G-10 — The alert test counts rules and series names; it never parses an expression

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `G2:tests/server/metrics.rs:alerts`
- **Evidence:** `tests/server/metrics.rs:169-186` (a hard-coded `8`, name tokens split out of the YAML text); `deploy/alerts.yml:5-64`; no `promtool` anywhere in the repository.
- **Cost:** A broken PromQL expression, a wrong unit in a threshold (`> 300` on seconds, `> 2` on drift) or a YAML indent slip passes the gate and the first sign is an alert that never fires. `docs/operations.md` and `alerts.yml` list the same eight names today, unchecked.
- **Fix:** run `promtool check rules deploy/alerts.yml` and a `promtool test rules` file in CI (one firing case per alert), and read the count from the file instead of `8`.
- **Guard:** `promtool` in `checks.yml`.

## Noted, lower value

- `tests/support/fakes.rs:732-925` `FakeIdempotency`, `FakeSpool`, `FakeConverter` are unused by any test (about 190 lines).

- `fuzz/seeds/json_moves_export/seed` has no `fuzz_targets/` file, no `[[bin]]` and no nightly matrix entry; nothing asserts targets, bins, seeds and the matrix in `.github/workflows/nightly.yml:11-28` agree.

- `crates/fastwa-store/src/db.rs:7-25` array against `crates/fastwa-store/migrations/*.sql`: agrees today, no test; a file left out of the array never runs.

- Environment variables read in `crates/` against `docs/configuration.md`: agree today (the documented extras are ignored WAHA names), no test.

- `tests/server/docs_parity.rs:96-104`: "Request" is a substring match anywhere in the section, and a doc heading for a removed route is not flagged. `routes_of` parses the Debug text of axum's `Router` (`:14-40`); it fails loud on a format change (`len() >= 40`).

- Process rule (author `fortino22`, no co-author or generated-by line, Conventional Commits) has no `commit-msg` hook and no CI check (`.git/hooks` empty). History is clean of trailers; five merge commits are authored `Fortino`.

- `tests/security/process.rs:6-13` calls `hardening::apply()` in the test process, which sets `RLIMIT_CORE` and dumpable for every test in the `security` binary.

- G11: no benchmark, no query-count assertion, no thresholded load test in the gate. `tests/capacity/` checks watermarks only; the soak and the drills are `#[ignore]` and manual (design choice, `docs/drills.md`); the soak's own RSS rule fails on a flat series (tracked).

- Four test bodies with no explicit assert (G6 above) are smoke tests; they fail on `unwrap`.

## Probed and clean

- G1 unsafe/unwrap/expect — `[workspace.lints]` plus `[lints] workspace = true` in all five crates (Cargo.toml:15-20); the only `#[allow]` in `crates/` is `clippy::missing_errors_doc` (five `lib.rs`); `forbid(unsafe_code)` present in every crate root, `tests/*/main.rs`, `fuzz/`, `spikes/`.

- G1 errors mapped in one place — `StatusCode` error values appear only in `crates/fastwa-server/src/error.rs`, plus `shell.rs:38,51` (sealed/draining 503) and `json.rs:48` (inbound match).

- G3 MCP scopes vs server scopes — `tests/mcp/tools.rs:469` lists tools for a key holding every server scope; added after a drift (commit 1120989).

- G3 alert series vs emitted metrics — `tests/server/metrics.rs:169-186`.

- G3 scope table vs documented scopes — `SCOPES` drives `tests/security/*`, `tests/mcp/tools.rs`.

- G7 world — no shared database, no `set_var`, ports are `127.0.0.1:0`, tempdirs everywhere (`tests/support/rig.rs`).

- G8 gate flags — `fmt --check`, clippy `-D warnings -W clippy::pedantic`, `cargo test --workspace` and `cargo-deny-action` all fail on a violation.

- Every `tests/<dir>/` is a registered `[[test]]` in `tests/Cargo.toml`, and every `.rs` file in each is declared by its `main.rs` (checked by script); no silently uncompiled test file.

## Not applicable

- G9 — the profile reports no gate results and the brief forbids running them. Suites not run: `cargo fmt`, `clippy`, `test`, `deny`, all drills, the nine `#[ignore]` tests. Do not read the absence as clean.

- G6 snapshots of large blobs — none; fixtures are small JSON files compared structurally (`tests/compat/fixtures.rs`).
