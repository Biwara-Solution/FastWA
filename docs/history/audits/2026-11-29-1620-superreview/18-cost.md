# Cost — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

No per-call charges exist (no model, SMS or mail provider); cost here is capacity, storage lifecycle and CI minutes. No price page was read, so no finding names money. The weight is in the hourly backup that ships free pages 168 times a week, and in CI that runs more than the change needs.

## Findings

### M-01 — The hourly backup ships the whole SQLite file, free pages included, and the file never shrinks

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `M5:crates/fastwa-store/src/backup.rs:copy_database`
- **Evidence:** `crates/fastwa-store/src/backup.rs:16-20`, `crates/fastwa-store/src/backup.rs:66-80`, `crates/fastwa-server/src/backup.rs:26-33`, `crates/fastwa-store/src/db.rs:41-46`, `crates/fastwa-core/src/webhooks.rs:18`, `docs/operations.md:124`, `docs/design.md:153`, `docs/design.md:160`
- **Cost:** The snapshot is a page-by-page copy made with the online backup API (`Backup::run_to_completion`). It is streamed raw (`application/vnd.sqlite3`) with no compression. The store sets no `auto_vacuum` and never runs `VACUUM`. `docs/operations.md:124` confirms that the file does not shrink. Pending outbox rows are never compacted, so one Wavely outage can grow `fastwa.db` up to the 1 GB outbox cap or past it. After the outbox drains, every hourly snapshot still carries the peak-size file. Wavely pulls one snapshot every hour and after each pairing, and keeps 7 days (design.md:160). That is at least 168 full copies per worker, at peak size, in SeaweedFS. The worker also needs the same amount of free disk to stage each copy. Example: a 1 GB spike leaves about 168 GB of backup storage per worker for a week, plus 1 GB moved every hour. The contents are mostly free pages.
- **Complexity:** backup bytes = 168 × peak file size → 168 × live page size
- **Fix:** Build the snapshot with `VACUUM INTO '<snapshot path>'` in place of the backup API. It writes a consistent, defragmented copy without free pages. Keep the same staging, sweep and integrity check. Separately, set `PRAGMA auto_vacuum = INCREMENTAL` through a migration (it needs one `VACUUM` to take effect). Then run `incremental_vacuum` after `compact`, so the live volume also gives space back.
- **Guard:** A store test that writes and deletes 10 MB of outbox rows, takes `snapshot()`, and asserts the snapshot is no larger than `(page_count - freelist_count) × page_size` plus one page.
- **Settle:** On a test store, compare `PRAGMA page_count` and `PRAGMA freelist_count` with the snapshot file size after an outbox drain.

### M-02 — Sixteen fuzz jobs run every night whether or not anything changed

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `M7:.github/workflows/nightly.yml:fuzz`
- **Evidence:** `.github/workflows/nightly.yml:3-5`, `.github/workflows/nightly.yml:13-30`, `.github/workflows/nightly.yml:37`, `.github/workflows/nightly.yml:40`
- **Cost:** The cron `17 2 * * *` starts 16 matrix jobs. Each one installs `cargo-fuzz` from source on nightly (line 37), builds the fuzz target, and fuzzes for 600 s. That is at least 160 runner-minutes of fuzzing a day, plus 16 installs and builds: about 15 minutes per job, roughly 240 minutes a day, roughly 7,000 a month. It runs on days with no commit and on days when only `docs/` changed. The fuzz targets cover only serde and the domain deserializers (open-work:263-264), which change rarely. Whether this is billed depends on the repository's visibility and plan, which cannot be checked here.
- **Fix:** Skip the run when no commit since the last successful run touched `crates/` or `fuzz/`. For example, a first job compares `git log --since=25.hours -- crates fuzz` and the matrix `needs` it with an `if`. Or move the schedule to weekly, and fuzz on push to `development` with a `paths` filter. Install `cargo-fuzz` with `taiki-e/install-action` (a prebuilt binary) instead of `cargo install`.
- **Guard:** A CI parity check, in the style of Wavely's `test_ci_parity.py`, that fails a `schedule` trigger with no change gate.
- **Settle:** Check the repository visibility and plan (`gh repo view Biwara-Solution/FastWA --json visibility`) and the Actions usage report for `nightly`.

### M-03 — The release builds arm64 under QEMU emulation, with full LTO and one codegen unit

- **Severity:** low · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `M7:.github/workflows/release.yml:arm64-qemu`
- **Evidence:** `.github/workflows/release.yml:10-11`, `.github/workflows/release.yml:19`, `.github/workflows/release.yml:45-54`, `.github/workflows/release.yml:59-72`, `Cargo.toml:30-32`
- **Cost:** The job runs on `ubuntu-latest` (amd64) and builds `linux/arm64` through `setup-qemu-action`. The release profile sets `lto = true` and `codegen-units = 1`, so the arm64 `cargo build --release` is an emulated, single-unit LTO link, many times slower than native. The push step builds both platforms a second time from the gha cache. Four tags have been released so far, so the total is small, but every release waits on the emulated build.
- **Fix:** Split the job into a matrix of native runners (`ubuntu-24.04` and `ubuntu-24.04-arm`). Each runner builds, scans and pushes by digest. A final job merges the two digests with `docker buildx imagetools create`, then signs.
- **Guard:** none.
- **Settle:** Compare the `Build arm64 for scanning` step's duration in the last release run with the amd64 step's.

## Noted, lower value

- M8 — Media to and from WhatsApp goes through each session's proxy (`crates/fastwa-whatsapp/src/protocol.rs:192-216`). Proxies are usually billed per GB, and no metric counts the bytes each session moves. The proxy bill is outside this repository and unverifiable here. A `fastwa_media_bytes_total{direction}` counter, with no session label, would show the trend.

- M5 — `Outbox::compact` sums `length(body)` across the whole outbox once a minute (`crates/fastwa-store/src/outbox.rs:395-399`). That is a full scan on the writer during an outage, when the table is largest. Performance owns it (P-01).

- M7 — `Dockerfile:36` runs `apt-get upgrade -y`, so the runtime layer changes whenever Debian publishes. The gha layer cache then misses on the final stage. The cost is small; Infrastructure owns reproducibility.

## Probed and clean

- M3 — Metrics carry one bounded label, `status` (`crates/fastwa-server/src/metrics.rs:105-107`). There is no per-session, chat or key label. The default log level is `info` (`crates/fastwa-server/src/config.rs:375`). Info lines appear only at start, restore, unlink and drain (`main.rs:90-155`, `protocol.rs:114`), and the per-request line is debug only (`docs/configuration.md:63`). whatsapp-rust's `log` output is not bridged into `tracing`.

- M5 — The other tables have sweeps. Audit uses 90 days (`audit.rs:49-52`). The send ledger and recent messages use 7 days (`messages.rs:259-262`, `sends.rs:176-180`, `recent.rs:75-79`). Inbound files expire (`files.rs:131`), as do the daily send counters (`keys.rs:347`). Delivered outbox rows have their body blanked on delivery (`outbox.rs:327`) and are kept 168 h for de-duplication (`crates/fastwa-core/src/webhooks.rs:19`). Spool and leftover snapshot files are swept at start (`backup.rs:51-63`).

- M7 — `checks.yml` and `nightly.yml` use `Swatinem/rust-cache@v2`. `release.yml` uses the gha buildx cache with `mode=max` per architecture, and the Dockerfile uses cargo-chef to cache dependency builds.

## Not applicable

- M2 (worker) — Each session holds a live WhatsApp WebSocket, so the worker must run around the clock. No burst workload runs on a permanent machine except the nightly fuzz (M-02).

- M6 — No call here is billed per unit. WhatsApp through whatsapp-rust carries no per-message charge, webhooks go to Wavely's own `channels`, and the MCP binary calls only this worker. Model token use (L2) does not exist in this repository.

- M8 (budgets/tags) — No cloud account or IaC lives here. Spend alerts and tags would sit in Wavely's Swarm-Infrastructure, outside this repository.
