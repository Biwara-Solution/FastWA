# Structure, SOLID and redundancy — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed dependency direction, the largest files, the composition root, port shape, duplication and test-only seams. The crate boundaries hold and the layout is the repository's own rule, so no layout target is written. The debt is local: session lifecycle policy sits in route files over the concrete store, the composition root is split between `main.rs` and `AppState`, and a handful of ports, fakes and helpers carry weight no caller uses.

## Findings

### A-01 — The composition root is split between `main.rs::run` and `AppState`, and callers patch fields after construction

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A5:crates/fastwa-server/src/state.rs:AppState::with_files`
- **Evidence:** - `crates/fastwa-server/src/main.rs:157-166` builds `Capacity` (with `LinuxStats`), the spool (`open_spool`) and `Files`; `crates/fastwa-server/src/state.rs:74-81` (`new`) builds the same spool and `Files` again; `state.rs:117-119` builds a second `Capacity` with `LinuxStats` inside `with_files`. - `crates/fastwa-server/src/main.rs:180` discards the one `with_files` built: `state.capacity = capacity.clone();`. - Tests do the same: `tests/support/rig.rs:94` (`state.capacity = ...`), `tests/media/convert.rs:437` and `:540` (`state.converter = ...`). `state.rs:120-127` hard-codes `Launch::Sandboxed` for the converter. - `main.rs` and `state.rs` change together in 9 of 137 commits; `main.rs::run` is 100 lines (`main.rs:134-233`) mixing binding, wiring, five background tasks and shutdown order.
- **Cost:** wiring drifts between two sites. `with_files` exists only so `main` can inject a `Capacity` it needs earlier (for `Inbound`), and the fix to that ordering is a field overwrite. Adding a collaborator means editing both files plus every test that patches a field; a field replaced after `Sessions`/`Messages` captured the old one would diverge silently (none does today).
- **Fix:** one constructor taking the three pieces a caller varies (`capacity: Arc<Capacity>`, `converter: Arc<dyn Converter>`, `files: Arc<Files>` with its spool) and building the rest; `main.rs` builds `Capacity` once and passes it, `rig` passes `FakeStats` capacity and a test converter. Delete `new` or make it the thin default over the same constructor. Split `run` into `wire`, `spawn_background`, `shutdown`.
- **Guard:** a test in `tests/server` that builds `AppState` with a `Capacity` over `FakeStats` and asserts `state.capacity` is the same `Arc` the `Inbound` received (no field assignment anywhere in `tests/`; `rg "state\.\w+ = "` returns nothing).

### A-02 — Session lifecycle, resume and export/import rules live in route files, over the concrete `Store`

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A6:crates/fastwa-server/src/sessions.rs:launch`
- **Evidence:** - `crates/fastwa-server/src/sessions.rs:198-321` (`existing`, `ensure_not_held`, `launch`, `reap`, `halt`, `unlink`, `resume`, `stop_all`): the task supervisor and the boot-time status-to-action policy (`Working|Starting` relaunch, `ScanQrCode` becomes `Stopped`, `Failed` adopts a reason) sit in the route file. - `crates/fastwa-server/src/sessions.rs:323-352` (`create`): reserve name, `put`, `set_session_network`, and on failure a compensating `delete`, all inside a handler. - `crates/fastwa-server/src/moves.rs:73-111`: export order (halt, export, hold, audit, mark returned) and confirm order (halt, clear signal state, delete, release, audit) are handler code calling `state.store.*` directly. - `crates/fastwa-server/src/main.rs:182`, `main.rs:223`, `crates/fastwa-server/src/unseal.rs:33`: the process root and another route call `sessions::resume` / `sessions::stop_all` in the route module. - `crates/fastwa-server/src/moves.rs:19` and `crates/fastwa-server/src/pairing.rs:18` import `existing`, `halt`, `live_view` from `sessions`; `crates/fastwa-server/src/media.rs:26` and `messages.rs:14` import `working_session`, `idempotency_key`, `sent_view` from `sending`. - `crates/fastwa-server/src/state.rs:51-65` (`AppState`) holds `Arc<Store>`; 37 `state.store.` calls across 14 server files.
- **Cost:** `fastwa-core::sessions::Sessions` is only the per-session run loop, so the rules for "what may run, what resumes, what an export holds" are reachable only through an axum router and a real SQLite `Store` (the rig in `tests/support/rig.rs:86` builds both). `sessions.rs` is the third most-changed server file (18 of 137 commits) and carries routes, validation (`prepare`, `sessions.rs:119-173`), supervision and boot policy together. A change to start/stop policy has to be edited beside request parsing, and `main.rs`/`unseal.rs` depend on a route module.
- **Fix:** move lines 198-321 of `sessions.rs` (task registry use, `launch`, `halt`, `unlink`, `resume`, `stop_all`) to a `supervisor.rs` in `fastwa-server`, taking the ports it needs (`SessionStore`, `Sessions`, `Protocol`, `RunningSessions`) rather than `AppState`; route files and `main.rs` call it. Move the shared request helpers (`working_session*`, `idempotency_key`, `sent_view`, `existing`) to a `requests.rs`. Leave the export/import step order as one function per step in a `fastwa-core` use case only if a second caller appears; the first move is the supervisor.
- **Guard:** an architecture test in `tests/server` that fails when `main.rs` or `unseal.rs` names a route module's function (`sessions::`, `sending::`), listing each allowed export.

### A-03 — The key lifecycle reads the wall clock inside `Store`, so overlap and day roll-over cannot be tested on a fake clock

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A5:crates/fastwa-store/src/keys.rs:now_secs`
- **Evidence:** - `crates/fastwa-store/src/keys.rs:58-64` (`now_secs` over `SystemTime::now`), used at `keys.rs:230`, `:271`, `:310`, `:333`, `:344` and `crates/fastwa-store/src/sessions.rs:159`, `:171`; `crates/fastwa-store/src/backup.rs:40`. - Every other timed component takes `Arc<dyn Clock>`: `Messages::new` (`state.rs:98-104`), `Sessions::new`, `WebhookSender::new`, `Files::new`; `tests/support/fakes.rs:895-924` is the `FakeClock`. - `tests/security/keys.rs:65`: `tokio::time::sleep(Duration::from_millis(3100))` to wait out a one-second overlap; `tests/security/keys.rs:101` asserts only `1..=86_400` for the daily-cap retry because the day boundary cannot be driven.
- **Cost:** a 3.1 s real sleep per run, and the daily send-cap roll-over and overlap expiry boundaries (the edges the rotation open-work entry at `docs/open-work.md:16` is about) have no deterministic test.
- **Fix:** give `Store` a clock (the `Clock` port is in `fastwa-core`, which `fastwa-store` already imports) or pass `now` into `verify_api_key`, `reserve_send`, `sent_today`, `rotate_*`; `SystemClock` is wired in `main.rs`.
- **Guard:** a test that rotates with overlap 2, advances `FakeClock` past it, and asserts the old secret is refused, with no `sleep` in `tests/security`.

### A-04 — The `Outbox` port mixes the producer and the delivery-loop halves, and the delivery loop does not use the port

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A4:crates/fastwa-core/src/port.rs:Outbox`
- **Evidence:** - `crates/fastwa-core/src/port.rs:336-366`: eight methods. Producers (`commit`, `commit_held`, `release`) are used through the trait by `crates/fastwa-core/src/sessions.rs:115,364-367` and `crates/fastwa-whatsapp/src/inbound.rs:25,83,159`. - The consumers (`due`, `delivered`, `retry_at`, `dead_letter`, `compact`) are called only from `crates/fastwa-server/src/webhooks.rs:189,193,300-326`, on the concrete `store: Arc<Store>` (`webhooks.rs:116`), and from two tests on `rig.store`. - `tests/support/fakes.rs:632-725`: `FakeOutbox` implements all eight; its two users (`tests/webhooks/envelopes.rs:177,281`, `tests/webhooks/inbound.rs`) drive only the producer half.
- **Cost:** every implementer (Store, FakeOutbox) must carry five methods that no caller reaches through the trait, so the port widens with each delivery feature and the fake grows with it; and the sender is untestable against a fake.
- **Fix:** split into `OutboxWriter` (`commit`, `commit_held`, `release`) and `OutboxQueue` (`due`, `delivered`, `retry_at`, `dead_letter`, `compact`); `WebhookSender` takes `Arc<dyn OutboxQueue>`; `Sessions` and `Inbound` keep the writer.
- **Guard:** a test constructing `WebhookSender` over a fake `OutboxQueue` (no `Store`) and delivering one row.

### A-05 — About 170 lines of test fakes have no user, in the file that every port change edits

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A7:tests/support/fakes.rs:FakeIdempotency`
- **Evidence:** - `tests/support/fakes.rs:731-803` (`FakeIdempotency`), `:804-864` (`FakeSpool`), `:865-893` (`FakeConverter`). - Search `FakeIdempotency|FakeSpool|FakeConverter` over the repository (excluding `target/`): hits only in `tests/support/fakes.rs`. Real `Store`, `FileSpool` and `FfmpegConverter` are used everywhere instead (`tests/media/convert.rs:437`). - `tests/support/fakes.rs` is 971 lines and `tests/support` appears in 35 of 137 commits, the most-touched folder after `docs`, `crates/fastwa-server` and `fastwa-core`.
- **Cost:** a port change to `Idempotency`, `Spool` or `Converter` (port.rs has 23 commits) forces edits to fakes nothing runs; the compiler is the only check they stay current, and they never test behaviour.
- **Fix:** delete the three fakes and their imports; keep `FakeProtocol`, `FakeClock`, `FakeStats`, `FakeSessionStore`, `FakeOutbox`.
- **Guard:** `unused_pub` style check: a test that greps `tests/support/fakes.rs` for `pub struct Fake\w+` and asserts each name appears in another test file.
- **Also seen by:** tests and guards.

### A-06 — Three one-line helpers are written again in the crates that already depend on the first copy

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A3:crates/fastwa-core/src/events.rs:hex`
- **Evidence:** - `hex`: `crates/fastwa-core/src/events.rs:17-22` is `pub` and imported by six server files (`convert.rs:11`, `files.rs:14`, `media.rs:13`, `moves.rs:8`, `webhooks.rs:6`, and `core/webhooks.rs:6`); byte-identical private copies at `crates/fastwa-store/src/keys.rs:66-71` and `crates/fastwa-whatsapp/src/backend.rs:59-64`, though both crates depend on `fastwa-core`. A third copy at `crates/fastwa-mcp/src/tools.rs:292-297` is justified: `fastwa-mcp` may import "an HTTP client only" (CLAUDE.md Layout). - `millis(Duration) -> UnixMillis`: `crates/fastwa-server/src/files.rs:69-71` and `webhooks.rs:71-73` identical; the same saturating conversion is inlined at `core/pairing.rs:27`, `server/audit.rs:69`, `server/main.rs:125`, `server/multipart.rs:71`, `server/request_id.rs:58`, `server/clock.rs:14`. - `locked` poison-recovering lock: `server/auth.rs:48`, `server/webhooks.rs:67`, `whatsapp/protocol.rs:52`, `core/presence.rs:31`, `server/spool.rs:157`, and 27 inlined `unwrap_or_else(PoisonError::into_inner)` sites.
- **Cost:** a behavioural change (what poisoning means for a lock holding the signal cache; how a duration that overflows saturates) has to be found in ten places. Low today because each is trivial.
- **Fix:** `hex` and a `duration_millis` helper stay in `fastwa-core` (a `fastwa_core::time` module beside `capacity`); `store` and `whatsapp` import `hex` from `fastwa_core::events` (or from `time`). Do not share `locked` across crates through a dependency; leave per-module copies or a `fastwa_core::sync::lock` function.
- **Guard:** a clippy `disallowed_methods` entry for `std::sync::PoisonError::into_inner` outside the one helper, in `clippy.toml`.

### A-07 — The "is this worker accepting" gate is copied into four handlers and the copies already differ

- **Severity:** low · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `A3:crates/fastwa-server/src/sessions.rs:capacity-gate`
- **Evidence:** - With a refresh first: `crates/fastwa-server/src/sessions.rs:324-327`, `crates/fastwa-server/src/moves.rs:142-145` (`refresh_or_keep(&state.capacity); if !state.capacity.accepting() { return Err(ApiError::AtCapacity) }`), and `shell.rs:42-45`. - Without a refresh: `crates/fastwa-server/src/media.rs:217-219` and `:397-399` read `state.capacity.accepting()` only.
- **Cost:** whether a request sees a fresh resource sample depends on which route it hit; `main.rs:26,195-201` keeps a 5 s watcher, so media decisions run on a sample up to 5 s old while session creation samples synchronously. A change to the gate (a new refusal reason, a metric) is made in four places.
- **Fix:** a single `AppState::admit()` (or an axum extractor) doing refresh-then-check, returning `ApiError::AtCapacity`; decide once whether media tolerates the stale sample and say so in `docs/design.md`.
- **Guard:** a test in `tests/capacity/watermarks.rs` that flips `FakeStats` to over-limit and expects 503 from `create`, `import` and both media routes without advancing time.
- **Settle:** read `docs/design.md` capacity section for whether media routes skip the refresh on purpose; if so the finding drops to a one-line helper.

### A-08 — Webhook event names are written in two places with no check that they agree

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A3:crates/fastwa-core/src/events.rs:webhook-event-names`
- **Evidence:** - Accepted list: `crates/fastwa-server/src/sessions.rs:25-34` (8 names), enforced at `sessions.rs:130-135`. - Emitted names: string literals at `crates/fastwa-core/src/events.rs:159-161`, `:200`, `:210`, `:230`, `:240`, `:262`, `:271`, `:288`, `:311`, `:336`, `:345`, `:438`, `:442`. - Search `tests/` for a test linking the two: `tests/sessions/routes.rs:142-151` rejects one unknown event; no test enumerates the emitted set against the accepted one.
- **Cost:** a ninth event added in `events.rs` is emitted but unsubscribable (the session config refuses it with 422) until someone also edits a handler constant; or the reverse leaves a name accepted that is never sent.
- **Fix:** define the event names once as constants (or an enum with `as_str`) in `fastwa-core::events`, build the accepted list from it, and import it in `sessions.rs`.
- **Guard:** test that every name `outbox_events` can produce for a representative of each `ProtocolEvent` variant is in `WEBHOOK_EVENTS`.

### A-09 — `port.rs` is the most-changed file in core and holds eight concerns behind one path

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `A2:crates/fastwa-core/src/port.rs:port`
- **Evidence:** - 556 lines, 23 commits (`git log --oneline -- crates/fastwa-core/src/port.rs`), imported by 91 files (`fastwa_core::port` / `crate::port`). - Holds: the `Redacted` secret wrapper (`port.rs:17-52`), the protocol event and error enums and the 15-method `Protocol` trait (`:117-264`), the store ports (`SessionStore` `:297`, `Outbox`, `Idempotency`, `MessageStore`, `SignalState` `:541`), the `Spool` and its error (`:446-470`), media intake and conversion ports, `Clock`. - The other core modules are one per feature (`sessions.rs` 370, `messages.rs` 288, `media.rs` 381); only `port.rs` is by kind.
- **Cost:** every feature edits the same file (merge friction, wide diffs); `Redacted`, used by 41 files for secrecy rather than as a port, lives among the traits.
- **Fix:** turn `port` into a directory module with `protocol.rs`, `store.rs`, `outbox.rs`, `spool.rs`, `clock.rs` and `secret.rs` (`Redacted`), with `pub use` re-exports in `port/mod.rs` so the 91 importers do not change.
- **Guard:** none beyond the compiler; keep each port file under 200 lines (an `infra` line-count test, as `tests/server/docs_parity.rs` does for docs).

## Noted, lower value

- `crates/fastwa-mcp/src/tools.rs:105-200` (`defs`, tool name as a string literal) and `:405-490` (`request`, a `match` on the same names): two string-keyed tables, no compile-time link; a def without an arm answers `Unknown` after being listed. `defs()` also rebuilds every JSON schema on each `list` and `call` (`tools.rs:365-386`). `tests/mcp/tools.rs:469` pins the scope names, not the tool set.

- `crates/fastwa-mcp/src/tools.rs:19` `MEDIA_KINDS` repeats `fastwa_core::media::MediaKind` wire names (`core/media.rs:31`); no parity test. Closed set of four; the crate may not import core.

- `crates/fastwa-server/src/healthcheck.rs:70` reads `FASTWA_BIND` itself with `DEFAULT_BIND` from `config.rs:20`. Keeps the `healthcheck` subcommand free of `WAHA_API_KEY`; a deliberate second read, one line.

- `crates/fastwa-server/src/main.rs:43-49` and `:70-71` parse `argv` in two places (`sandbox`/`healthcheck` in `main`, `restore` in `serve_forever`).

- `crates/fastwa-server/src/main.rs:100-131`: `start_delivery` and `release_stale_held` both call `release_held` with the same warn-and-continue match.

- Test-only seams that are `pub` in production crates because tests live outside the crates (CLAUDE.md "Tests"): `crates/fastwa-server/src/convert.rs:201` `with_limit`, `spool.rs:162` `used_bytes`, `fastwa-store/src/lib.rs:100,128` `signal_cache_bytes`, `commit_count`, `fastwa-whatsapp/src/protocol.rs:152,158,164` `with_dialer`, `with_websocket_url`, `with_unlink_wait`. Each has zero production callers (search over `crates/`). Consequence of the stated rule; `fastwa-server/src/lib.rs:4-37` therefore exports all 38 modules.

- `crates/fastwa-store/src/lib.rs` `Store` implements six core ports and exposes keys, files, moves, audit, dead-letters and backup directly (11 module files). It is a facade by capability file, not a finding by itself; it is the type behind A-02.

- `crates/fastwa-core/src/sessions.rs:115,140-154`: `outbox` is `Option<Arc<dyn Outbox>>` set by `with_outbox`; `queue` (`:363-367`) silently skips when absent. A required collaborator held as optional.

- `tests/support/` mixes two things: `fakes.rs`, `rig.rs`, `sink.rs` compiled into the `fastwa_tests` library through `#[path]` in `tests/lib.rs:3-10`, and the `support` test target (`support/main.rs` = `mod replay;`). Works; a reader looking for where `Rig` is compiled has to read `lib.rs`.

- Scope vocabulary: `ADMIN_SCOPE = "*"` (`fastwa-store/src/keys.rs:19`) and `ALL_RECIPIENTS = "*"` (`server/scopes.rs:22`, `mcp/tools.rs:20`) are the same character meaning two things; the MCP's own config scope is the string `"admin"` (`mcp/tools.rs:112`, `:360`).

## Probed and clean

- A1 - Dependency direction: `Cargo.toml` of each crate against the CLAUDE.md table. `fastwa-core` imports no crate of ours and none of whatsapp-rust, rusqlite, axum (search `use (axum|rusqlite|whatsapp_rust|wacore)` over `crates/fastwa-core`: none). whatsapp-rust appears only in `crates/fastwa-whatsapp/src/{backend,chat,events,inbound,media,protocol,transport}.rs`; rusqlite only in `fastwa-store/src/*`. No driver type crosses a port: `StoreError` and `ProtocolError` are core types, `Redacted` wraps `String`. The one boundary guard is the Cargo dependency graph, which holds; no alias or `dyn Any` route found.

- A2 - Largest files: `fastwa-whatsapp/src/backend.rs` 791 (implements five whatsapp-rust store traits, 3 commits, one capability), `fastwa-mcp/src/tools.rs` 648, `fastwa-core/src/port.rs` 556 (filed), `fastwa-whatsapp/src/protocol.rs` 497, `fastwa-server/src/sessions.rs` 473 (filed under A-02). No cap is stated. Longest function: `main.rs::run` 100 lines (filed). No function past that outside tables (`defs`, `allowed_syscalls`).

- A4 - Other ports: `Protocol` is 15 methods, all used (sessions loop, messages, contacts, presence, pairing); `FakeProtocol` and `WhatsappProtocol` implement all without stubs (`rg "unimplemented|not implemented"` over `crates/` and `tests/support`: none). `SessionStore`, `Spool` are aggregate-wide and used.

- A5 - `WhatsappProtocol` receives its state, proxies, dialer and inbound through its constructor (`protocol.rs:124-147`); `Messages::new`, `Sessions::new`, `WebhookSender::new` take ports. No global singleton or service locator found (`rg "static .*OnceLock|lazy_static"` over `crates/`: none).

- A6 - `contacts.rs`, `presence.rs`, `pairing.rs` handlers are thin pass-throughs to `Protocol`; no business rule worth a use case (`@lid` suffix check at `contacts.rs:77-86` is request validation).

- A8 - `#[allow]`/`#![allow]`: five, all `clippy::missing_errors_doc` at each crate's `lib.rs:2`. `unsafe`: none (`#![forbid(unsafe_code)]` in all seven roots). `.unwrap()`/`.expect(`: none in `crates/`. Comments: `rg "^\s*//|\s//\s"` over `crates/`: none (rule holds). `panic!/todo!/unimplemented!`: none.

- A9 - One error mapping: `crates/fastwa-server/src/error.rs:84-90` (`From<fastwa_store::Error>`) is the single HTTP mapping, as CLAUDE.md says. Scope names parity between server and MCP is pinned by `tests/mcp/tools.rs:469`. Route/docs parity by `tests/server/docs_parity.rs`.

- A10 - Names: "move/export/import/bundle/held" (`moves.rs`, `SessionBundle`, `hold_session`) is design.md's own W11 "move" vocabulary, a deliberate translation; "dead letter" is consistent across `dead.rs`, `DeadLetter`, `dead_letters.rs` and docs.

- A11 - Environment reads: all in `crates/fastwa-server/src/config.rs` and `crates/fastwa-mcp/src/config.rs` through `from_lookup`, plus the one noted in `healthcheck.rs`. `std::env::current_exe`, `current_dir`, `consts::ARCH` are not configuration.

- A12 - Folders and change spread: the median commit touches 4 top-level folders (distinct: `docs`, `crates/<crate>`, `tests/<feature>`, `tests/support`, `Cargo.lock`); feature commits (53) median 6. Feature work spreads across `fastwa-core`, `fastwa-store`, `fastwa-whatsapp`, `fastwa-server` and `tests/<feature>`, by design: CLAUDE.md "Layout" and `docs/design.md` choose crate-by-kind and the "May import" column holds the boundaries. Not a finding (layout the records chose, cited). The hottest in-crate files are the wiring ones: `fastwa-server/src/lib.rs` in 26 commits (one `pub mod` and one `.merge` per route file) and `main.rs` in 25.

- A13 - No `utils`, `helpers`, `common`, `shared`, `lib` or `misc` folder or file. `access.rs` (65 lines), `json.rs` (68) are named by what they provide.

- A14 - Cross-crate reach: `fastwa-mcp` imports no crate of ours; `fastwa-whatsapp` and `fastwa-store` import only `fastwa-core`; the server imports store, whatsapp and core as the table allows. Within `fastwa-server` the reach between route files is filed as A-02.

- A15 - Naming: one case convention (snake_case modules, singular feature names under `tests/`). Test registration: all 19 test folders have a `[[test]]` entry in `tests/Cargo.toml` and every `*.rs` in each folder has its `mod` line in its `main.rs` (checked by script over `tests/`; `tests/sessions/move.rs` is `mod r#move;`). No test is skipped today; see Missing guards.

- A16 - `spikes/` (1,592 lines, its own workspace, `docs/spikes.md`: "throwaway ... never shipped") holds a copy of the proxy transport that `fastwa-whatsapp/src/transport.rs` productized; kept on purpose by the record, so excluded below. `fuzz/` (16 targets) imports server request types, which is why they are `pub`.

- A17 - Not Rust-relevant as a switch: the compiler is always strict. `[lints] workspace = true` is inherited by all five crates (`crates/*/Cargo.toml`); `unwrap_used`/`expect_used` are `deny` workspace-wide (`Cargo.toml:24-25`). `tests/Cargo.toml` takes only `unsafe_code = forbid` of its own (tests may unwrap, per CLAUDE.md).

## Not applicable

- A17 (as a type-checker setting) - Rust has no non-strict mode; the lint levels are covered above.
