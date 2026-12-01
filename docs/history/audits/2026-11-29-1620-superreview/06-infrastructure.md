# Infrastructure — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Deployment configuration here is the Dockerfile, three workflows and the alert rules; the stack file lives in Wavely. The debt is in the release path: the scanned image is not provably the pushed image, the scanner runs with the Docker socket in the job that signs, the release has no gate, and the ffmpeg stage depends on a third party's daily builds.

## Findings

### I-01 — The Trivy scanner runs from a mutable tag with the Docker socket inside the job that can push and sign

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `I10:.github/workflows/release.yml:TRIVY`
- **Evidence:** .github/workflows/release.yml:9, .github/workflows/release.yml:13-16, .github/workflows/release.yml:21-25, .github/workflows/release.yml:41-44, .github/workflows/release.yml:55-58
- **Cost:** `aquasec/trivy:0.69.3` is a tag, not a digest, and is run with `-v /var/run/docker.sock:/var/run/docker.sock` after `docker/login-action` stored the GHCR credential on the runner, in a job holding `packages: write` and `id-token: write`. Whoever can move that tag gets root on the runner through the socket, the GHCR write token and the OIDC identity cosign signs with: a signed, scanned-looking `fastwa` image. Base images are pinned by digest and `open-work.md:167-168` tracks only action tags, so this pull is not covered by any record.
- **Fix:** pin `aquasec/trivy@sha256:<digest>`; scan with `--input` on an exported tarball (`docker save`) instead of mounting the socket; run the scan before `docker/login-action`, or in a job without `packages: write`/`id-token: write`.
- **Guard:** a check in `checks.yml` that fails any `docker run` image or `uses:` in `.github/workflows` without `@sha256:`.

### I-02 — A release tag ships with no gate, and the image no check has started

- **Severity:** medium · **Effort:** M · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `I7:.github/workflows/release.yml:image`
- **Evidence:** .github/workflows/release.yml:1-5, .github/workflows/checks.yml:8-20, docs/design.md:345-346, tests/drills/image.rs:86
- **Cost:** `release.yml` builds, signs and pushes any `v*` tag with no `needs:` on fmt, clippy, tests or `cargo deny`, and nothing checks the tag is on `main`, so a tag on an unchecked commit produces a signed production image. `checks.yml` never builds the `Dockerfile`, so a broken Dockerfile (the ffmpeg checksum, a `.dockerignore` change, a new crate the `cargo chef cook -p` list misses) is found only when a release is cut. `docs/design.md:345` promises "`cargo audit`, a Docker build without push" on every pull request; neither exists. Tests found the same hole from the other side: the image drill (`tests/drills/image.rs:86`) is `#[ignore]` and nothing runs the built image under the stack's flags (read-only root, tmpfs `/scratch`, user 10001) before it is signed and pushed. The record that claims a CI Docker build is filed under K-08.
- **Fix:** in `release.yml`, add a first job that runs the four gates (or call `checks.yml` as a reusable workflow) and verify `git merge-base --is-ancestor $GITHUB_SHA origin/main`; make `image` `needs:` it. In `checks.yml`, add a `docker/build-push-action` amd64 build with `push: false` (cache scope shared with release). Also `docker run` the amd64 scan image with the stack's container flags and run `tests/drills/image.rs` before the push.
- **Guard:** the same `needs:` chain; the build step in `checks.yml` is its own guard.
- **Also seen by:** tests and guards, dependencies.

### I-03 — The release scans one build and pushes another

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `I9:.github/workflows/release.yml:scan-and-push`
- **Evidence:** .github/workflows/release.yml:31-40, .github/workflows/release.yml:45-54, .github/workflows/release.yml:59-72, Dockerfile:34-36
- **Cost:** Trivy gates `fastwa:scan-amd64`/`fastwa:scan-arm64`, two `load: true` builds; the signed image is a third `docker/build-push-action` run. It is the same bytes only when every layer hits the GHA cache. The runtime stage runs `apt-get update && apt-get upgrade -y` on a digest-pinned base, so on any cache miss (GHA evicts at its size limit, and the push step has no `cache-to` of its own) the pushed layer holds whatever Debian published at that minute, which Trivy never saw, and cosign then signs it. The digest pin on `debian:bookworm-slim` also stops making the runtime layer reproducible: two builds of tag `v1.0.2` can differ.
- **Fix:** build once per architecture with `push: true, outputs: type=image,push-by-digest=true` (or push to a staging tag), run Trivy against `ghcr.io/biwara-solution/fastwa@<digest>`, then add the version tag and sign that digest. Drop `apt-get upgrade -y` and bump the base digest instead (the open-work note already expects a digest bot).
- **Guard:** a release step that compares the scanned image id with the pushed manifest digest and fails on mismatch.

### I-04 — The ffmpeg stage downloads a dated autobuild at every build

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** debt · **Status:** new
- **Fingerprint:** `I10:dockerfile:ffmpeg-autobuild`
- **Evidence:** Dockerfile:18-31
- **Cost:** the build pulls `https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/...` from a third party's rolling daily releases. The checksum stops a swapped file, but if the publisher prunes old autobuild releases the `Dockerfile` stops building at that commit, and an urgent rebuild (base CVE, `Cargo.lock` patch) fails with no fallback; every release also depends on GitHub release downloads being up. `open-work.md:209-215` tracks the size and licence of this build, not its availability.
- **Fix:** mirror the two pinned tarballs (and the LGPL source offer the open-work entry already needs) as a release asset of this repository or an OCI artifact on GHCR, and fetch from there by digest.
- **Guard:** the `checks.yml` image build proposed in K-08 fails the day the URL 404s, before a release needs it.
- **Settle:** read the FFmpeg-Builds README retention policy, or check whether release `autobuild-2026-10-31-12-59` still exists.

## Noted, lower value

- I1 · Image `HEALTHCHECK` has no `--start-period`/`--interval`; `Store::open` runs a full `PRAGMA integrity_check` and migrations before the listener binds, so on a large store a plain `docker run` reports unhealthy during start. Wavely overrides with `start_period: 20s`. Dockerfile:46, crates/fastwa-server/src/main.rs:133-147, crates/fastwa-store/src/db.rs:47-53. Plausible; settle by timing `integrity_check` on a production-sized `fastwa.db`.

- I1 · Shutdown needs up to 40 s (30 s drain + 10 s session close) but a plain `docker stop` grants 10 s; README's `docker run` gives no `--stop-timeout`. docs/configuration.md:67, README.md:17-20.

- I2 · `axum::serve` is run with no header-read or idle timeout set by this code; whether hyper applies one by default was not verified (axum 0.8.9 source not on disk). Private overlay only. crates/fastwa-server/src/serve.rs:16-25. Plausible.

- I8 · README quickstart publishes the API on all host interfaces (`-p 3000:3000`) and pins `:0.1.0`, the retired build whose logout could not unlink (open-work.md:306-309); security.md:7 says the worker listens on a private network only. README.md:17-20.

- I9 · `.dockerignore` does not exclude `tests/`, `fuzz/`, `.claude/`, `*.md` (except `docs`); an edit to a test invalidates the builder `COPY . .` layer and recompiles the workspace, and a local `.claude/settings.local.json` enters the build context (builder stage only, not shipped). .dockerignore:1-10, Dockerfile:9,14.

- I9 · Runtime image ships `fastwa-mcp` beside the worker binary; chosen in docs/mcp.md:3, so excess is small and recorded.

- I9 · `VOLUME /data` creates an anonymous volume when a user forgets `-v`, so `docker rm -v` loses the store and every session. Dockerfile:44.

- I10 · Nightly fuzz uses `dtolnay/rust-toolchain@nightly`, floating; fuzz-only, no artefact shipped. .github/workflows/nightly.yml:33.

- I10 · cargo-chef base tag reads `latest-rust-1.99.1` but is digest-pinned, so it does not float. Dockerfile:1.

## Probed and clean

- I5 — SQLite opens WAL with `synchronous=FULL`, `temp_store=MEMORY` (root fs read-only), integrity check at open; data on the `/data` volume, the only writable path. crates/fastwa-store/src/db.rs:41-55, Dockerfile:39-44. Matches design.md:159.

- I8 — no literal secret in `Dockerfile`, workflows or `deploy/`; `.env*` gitignored and dockerignored; secrets read from `*_FILE` mounts with mode warning; build args carry only ffmpeg tags. Dockerfile, .gitignore:5-6, .dockerignore:5-6, docs/configuration.md:34-42. The env var left in `/proc/<pid>/environ` is tracked (open-work.md:7-10).

- I9 — multi-stage (chef/planner/builder/ffmpeg/runtime), runtime copies only two stripped binaries, ffmpeg, licence files; runs as uid 10001, `tini` as PID 1, `MALLOC_ARENA_MAX=2`. Dockerfile:33-47. Shell kept by choice (open-work.md:158-161).

- I10 — base images pinned by digest; toolchain 1.99.1 agrees across `rust-toolchain.toml`, `Dockerfile:2`, `checks.yml:13`; cargo-fuzz pinned `0.13.2`; no auto-updater, watchtower off by design (design.md:348).

- I11 — every variable `config.rs` reads appears in `docs/configuration.md` with the same default (`config.rs:20-33` vs `configuration.md:9-32`); healthcheck's `FASTWA_BIND` default is the shared `DEFAULT_BIND`; ignored Wavely variables listed (configuration.md:55-57). `fastwa-mcp` variables are in docs/mcp.md.

- I6 — each worker is one replica by design: sessions and Signal keys live in that worker's local SQLite, moves go through export/import (design.md:243, design.md:410). Two workers are the stated minimum.

## Not applicable

- I3 — no realtime server (Centrifugo or similar) in this repository; webhooks are outbound HTTP (Events domain).

- I4 — no change-data capture or connector; the outbox is in-process SQLite.

## Configuration not here

- Service definitions (limits 384M/1 CPU, `stop_grace_period: 45s`, healthcheck timings, tmpfs `/scratch`, secrets, placement, `failure_action: rollback`) live in Wavely's `deploy/wavely-stack.yml`; the sweep could not hold them to `docs/security.md:65-75`. Seen in passing: Wavely mounts `/scratch` with `mode: 1777`, while `docs/configuration.md:24` and `docs/security.md:94` recommend `uid=10001,mode=0700`.

- Whether any Prometheus loads `deploy/alerts.yml` (platform-infra's `observe` profile) — would check rule load and the `instance` label.

- Host settings: swap and `kernel.core_pattern` on the Swarm nodes (Swarm-Infrastructure Ansible) — open-work.md:290-296.

- GHCR package visibility and pull tokens; GitHub repository rulesets (whether `v*` tags are protected) — would bound the ungated-release finding.

- The master key's custody and the unseal caller (Wavely) — would check that the key never reaches the stack file.
