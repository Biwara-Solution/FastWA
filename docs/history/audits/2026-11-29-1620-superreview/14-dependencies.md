# Dependencies and build — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Probed manifests, lockfiles, toolchain pins, build scripts and CI triggers. The dependency graph is tight (one library per job, one forced version with a recorded reason, no git sources). The debt is in what the gate does not build: `--locked`, `fuzz/`, the `dhat-heap` feature, and a trigger set that runs the full gate twice per change.

## Findings

### B-01 — CI resolves without `--locked`, the image build with it

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `B3:.github/workflows/checks.yml:no-locked`
- **Evidence:** .github/workflows/checks.yml:18-19 (`cargo clippy --workspace …`, `cargo test --workspace`, no `--locked`); Dockerfile:11,13 (`cargo chef cook --release --locked`, `cargo build --release --locked`).
- **Cost:** a manifest edit committed without its `Cargo.lock` update passes the gate. CI rewrites the lock in its runner and tests that tree. The release build then refuses the stale lock, or (if the lock is updated later) ships a tree the gate never tested. Combined with the missing image build (K-08), nothing catches this before a tag. Tests found the same flag missing and add that `fuzz/` and `spikes/` carry their own lockfiles that no gate reads.
- **Fix:** add `--locked` to both cargo steps in `checks.yml` and to the gate lines in CLAUDE.md.
- **Guard:** the flag itself. A grep check in CI that every `cargo build|test|clippy` line in workflows carries `--locked`.
- **Also seen by:** tests and guards.

### B-02 — Every change runs the full gate twice, docs included

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `B8:.github/workflows/checks.yml:triggers`
- **Evidence:** .github/workflows/checks.yml:2-5 (`pull_request` plus `push` to `main` and `development`; no `paths-ignore`, no `concurrency`); git history: PRs merge into `development` (`98e1543 Merge pull request #10 … into development`), and 12 of the 137 non-merge commits touch only `docs/`, `README.md`, `THIRD_PARTY.md`, `CLAUDE.md` or `deploy/`.
- **Cost:** each PR builds and tests the workspace on the PR, again on the push of the merge commit to `development`, and twice more on the way to `main`. Each run does a clippy build plus a test build of the whole workspace, with an LTO-free but full whatsapp-rust and rusqlite-bundled compile on a cache miss. Docs-only PRs pay the same. No run logs are on disk to state minutes. Cost counts the same trigger as CI minutes: since 2026-11-01, 12 non-merge commits touched only docs or markdown and each ran the full Rust gate.
- **Fix:** add `paths-ignore: ['docs/**', '**/*.md', 'deploy/**']` to `pull_request`, and `concurrency: { group: checks-${{ github.ref }}, cancel-in-progress: true }`. Keep the push run on `main` only, or drop it if branch protection requires the PR run.
- **Guard:** none; workflow config.
- **Also seen by:** cost.

### B-03 — `fuzz/` sits outside every gate except a nightly build on a floating nightly

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `B6:fuzz/cargo.toml:outside-gates`
- **Evidence:** Cargo.toml:3 (`exclude = ["fuzz"]`); fuzz/Cargo.toml:22 (own `[workspace]`); fuzz/src/lib.rs:8-9 and fuzz/fuzz_targets/json_keys_create.rs:6 (name `fastwa_server::json::ApiJson`, `fastwa_server::multipart::Parts`, `fastwa_server::keys::CreateIn`); .github/workflows/checks.yml:17-18 (`cargo fmt --all`, `cargo clippy --workspace` cover only the root workspace); .github/workflows/nightly.yml:33 (`dtolnay/rust-toolchain@nightly`, unpinned).
- **Cost:** renaming or moving any of the 16 request types the fuzz targets name passes the PR gate and breaks all 16 nightly jobs the next morning. Fuzz code is never formatted or linted. A nightly compiler regression fails the fuzz run with no change on our side, and the same run cannot be repeated later.
- **Fix:** add a `cargo check --manifest-path fuzz/Cargo.toml --locked` step to `checks.yml` on stable (`cargo check` of a `libfuzzer-sys` crate builds without the sanitizer flags), plus `cargo fmt --manifest-path fuzz/Cargo.toml --check`. Pin the nightly to a date (`dtolnay/rust-toolchain@master` with `toolchain: nightly-YYYY-MM-DD`). Confirm first that `libfuzzer-sys 0.4` compiles under `cargo check` on stable.
- **Guard:** the new check step.
- **Also seen by:** tests and guards.

### B-04 — The `dhat-heap` drill code is never compiled by the gate

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `B6:tests/cargo.toml:dhat-heap`
- **Evidence:** tests/Cargo.toml:33-36 (optional `dhat`, feature `dhat-heap`); tests/drills/main.rs:9-11 and tests/drills/soak.rs:467,490,535-547 (`#[cfg(feature = "dhat-heap")]` blocks); .github/workflows/checks.yml:18-19 (no `--all-features`); deny.toml:1-2 (`[graph] all-features = false`, so `cargo deny` never sees `dhat` either).
- **Cost:** the heap-owner profiling that docs/drills.md:137 and docs/operations.md:177 rely on can stop compiling unnoticed. The next memory investigation then starts by fixing the drill. `dhat` and its tree also skip the licence and advisory check.
- **Fix:** run clippy with `--all-features` (only `dhat-heap` exists), and set `[graph] all-features = true` in `deny.toml`.
- **Guard:** the flag in the gate.

### B-05 — `http-body-util` declared in `tests` and never used

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `B1:tests/cargo.toml:http-body-util`
- **Evidence:** tests/Cargo.toml:29; no `http_body_util` or `BodyExt` anywhere under `tests/` (searched all `*.rs`).
- **Cost:** one dead edge in the test crate's graph; no runtime weight (the server uses it, crates/fastwa-server/Cargo.toml:34).
- **Fix:** delete the line.
- **Guard:** `cargo machete` or `cargo-udeps` is not configured; none proposed for one line.

### B-06 — Declared `rust-version` 1.94 is never built, and the resolver honours it

- **Severity:** low · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `B5:cargo.toml:rust-version`
- **Evidence:** Cargo.toml:2 (`resolver = "3"`), Cargo.toml:16 (`rust-version = "1.94"`); rust-toolchain.toml:2 (`channel = "1.99.1"`); .github/workflows/checks.yml:13 (`dtolnay/rust-toolchain@1.99.1`); Dockerfile:1-2 (1.99.1).
- **Cost:** every gate and the image use 1.99.1, so nothing proves the 1.94 claim. With resolver 3, `cargo update` avoids dependency releases whose own `rust-version` is above 1.94. The tree can then hold back fixes the shipped compiler could build. The field also tells readers a support window nobody checks.
- **Fix:** set `rust-version = "1.99"` to match the toolchain, or drop it. The crates are `publish = false` binaries with one pinned toolchain.
- **Guard:** a test in `tests/` that reads both files and checks that `rust-version` matches the `rust-toolchain.toml` channel's minor.
- **Settle:** Cargo reference, "resolver.incompatible-rust-versions": confirm the default is `fallback` under `resolver = "3"`.

## Noted, lower value

- `deny.toml:30` `multiple-versions = "allow"` carries no reason. Today's lock has eight duplicated pairs, all transitive (base64 0.22/0.23, getrandom 0.2/0.4, hashbrown, syn 2/3, foldhash, miniz_oxide, prettyplease, windows-sys; Cargo.lock). `warn` would surface new ones.

- THIRD_PARTY.md:8 says every crate in `Cargo.lock` is checked by `cargo deny`; with `all-features = false` (deny.toml:2) `dhat` is not. See B-04.

- The image ships no licence texts for its Rust crates (THIRD_PARTY.md:6-9; Dockerfile:44 copies only `LICENSE` and `THIRD_PARTY.md`). MIT and Apache-2.0 ask for the notice in binary copies. The package is private (docs/design.md:346), so this is low until it goes public.

- `spikes/` is a third workspace with its own lock (spikes/Cargo.toml:7, `anyhow`, `env_logger`, whatsapp-rust with `sqlite-storage`), built by no gate. It is a historical record and will stop compiling at the next toolchain bump. Either freeze it in the record or delete the crate and keep docs/spikes.md.

- docs/design.md:341 says `rust:1-slim` with cargo-chef; Dockerfile:1 uses `lukemathwalker/cargo-chef:latest-rust-1.99.1-slim-bookworm` pinned by digest. The code is better than the record; fix the record.

- docs/design.md:345 says nightly runs the drills against the image from main; .github/workflows/nightly.yml:9-45 runs fuzzing only. The drills not running live is tracked (docs/open-work.md:173); the record of what nightly does is not.

- Dockerfile:36 `apt-get upgrade -y` in the runtime stage makes the image depend on the build day, even though the base is pinned by digest. This belongs to Infrastructure; listed for the hand-off.

## Probed and clean

- B1 — Here: every `[dependencies]` entry in the five crate manifests against `use`/path references in each crate's `src/`. All are imported. One job, one library: HTTP client `ureq` everywhere (server, whatsapp, mcp); `png` (crates/fastwa-server/src/pairing.rs:69) is the same 0.18.1 that `image` pulls (Cargo.lock:1134,1392-1393), so it is no second copy; `rustix` and `libc` split cleanly (libc only for seccomp syscall numbers in crates/fastwa-server/src/sandbox.rs). `dhat` is optional and feature-gated, so it is not a runtime dependency.

- B2 — Here: the only forced version is `whatsapp-rust = "=0.7.0"` (Cargo.toml:49), with its reason at docs/design.md:383. There are no `[patch]` or `[replace]` sections. The one advisory ignore has a removal condition (docs/open-work.md:76-78).

- B3 — Here: `Cargo.lock`, `fuzz/Cargo.lock` and `spikes/Cargo.lock` are all tracked, one per workspace. `fuzz/Cargo.lock` agrees with the root lock on every shared crate; it adds only `arbitrary`, `jobserver`, `libfuzzer-sys` and `fastwa-fuzz`. The only gap is `--locked` (B-01).

- B4 — Here: there are no git or path-URL dependencies (no `source = "git` in Cargo.lock). The ffmpeg fetch is pinned by tag and sha256 per architecture (Dockerfile:18-30). `cargo-fuzz` is installed with `--version 0.13.2 --locked` (nightly.yml:37). Base images are pinned by digest (Dockerfile:1,16,34), and so is the Trivy image tag (release.yml:9). Build scripts come only from expected native crates (rusqlite `bundled`, ring).

- B5 — Here: the toolchain is 1.99.1 in rust-toolchain.toml:2, checks.yml:13 and Dockerfile:1-2, and it matches. Formatter edition matches the crate edition (rustfmt.toml:1, Cargo.toml:15). The exceptions are B-06 and the nightly part of B-03.

- B6 — Here: the root workspace has `rustfmt.toml`, `clippy.toml`, workspace lints (Cargo.toml:19-25) and `deny.toml`, and the gate runs all four (checks.yml:17-20, CLAUDE.md gates). The `tests` crate opts out of workspace lints deliberately (tests/Cargo.toml:117-118; CLAUDE.md allows unwrap in `tests/`). The exceptions are B-03 and B-04.

- B8 — Here: the Rust cache is present (checks.yml:16, nightly.yml:34-36). Release uses GHA layer cache scopes (release.yml:39-40,53-54,70-72). The gates in CLAUDE.md all run locally. The exceptions are K-08 and B-02.

## Not applicable

- B7 — this needs each pinned framework's current deprecation notices (axum 0.8, tokio 1, rusqlite 0.43, ureq 3, image 0.25, whatsapp-rust 0.7.0). context7 failed to connect, network fetches are out of scope, and the local registry cache does not hold these crates. Partial evidence: no `allow(deprecated)` appears anywhere in `crates/`, `tests/` or `fuzz/src`, and the gate's `-D warnings` (checks.yml:18) turns rustc's `deprecated` lint into an error. So any use deprecated in the locked versions would already fail CI. Deprecations announced only for the next major are unchecked.
