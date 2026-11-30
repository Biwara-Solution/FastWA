#!/bin/sh
set -eu
here="$(cd "$(dirname "$0")/.." && pwd)"
docker build -q -t fastwa-gate "$here/gate" >/dev/null
docker run --rm \
  -v "$here:/w" \
  -v fastwa-gate-cargo:/cache \
  -e CARGO_TARGET_DIR=/cache/target \
  -e CARGO_HOME=/cache/home \
  -e PATH=/cache/home/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  fastwa-gate sh -c '
    cargo fmt --all --check &&
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings -W clippy::pedantic &&
    cargo test --workspace --locked &&
    cargo deny check &&
    cargo fmt --manifest-path fuzz/Cargo.toml --check &&
    cargo check --manifest-path fuzz/Cargo.toml --locked'
