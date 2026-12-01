# FastWA

A headless WhatsApp gateway in Rust: one binary that holds many WhatsApp sessions, serves them
over HTTP, and ships as a Docker image on GHCR. No dashboard, no frontend.

- Decisions after the first build: `docs/decisions.md`. Owed work a review found and nobody has filed yet: `docs/open-work.md`.

## Layout

| Path | Holds | May import |
| --- | --- | --- |
| `crates/fastwa-core` | domain types, port traits, use cases, one module per feature | nothing of ours |
| `crates/fastwa-store` | SQLite, encryption at rest, outbox, idempotency | `fastwa-core`, rusqlite |
| `crates/fastwa-whatsapp` | the `Protocol` port on whatsapp-rust | `fastwa-core`, whatsapp-rust |
| `crates/fastwa-server` | the `fastwa` binary: routes, auth, webhooks, spool, wiring | every crate above |
| `crates/fastwa-mcp` | the `fastwa-mcp` binary | an HTTP client, and axum for its own HTTP transport |
| `tests/` | every test, one folder per feature, plus `support/` fakes and `drills/` | every crate |

Only `fastwa-whatsapp` imports whatsapp-rust. Only `fastwa-store` imports rusqlite. Use cases
depend on the traits in `fastwa-core::port`, never on an adapter.

## Code

- Every code edit loads `ponytail:ponytail` at its default level: the smallest change that fully
  solves the task, no abstraction without a second user, no new dependency where the standard
  library or a crate already in `Cargo.lock` does the job.
- Every code edit and every piece of prose loads `antislop:antislop`, with `antislop-code` for
  code and `antislop-copywriting` for README, docs, error messages and commit messages.
- No comments in source. Names carry intent; a reason that needs words goes in `docs/`. This rule
  outranks ponytail's `shortcut:` markers: a deferred shortcut becomes a GitHub issue.
- `#![forbid(unsafe_code)]` in every crate. No `unwrap` or `expect` outside `tests/`.
- Errors are `thiserror` enums per module, mapped to HTTP status in one place in `fastwa-server`.
- All HTTP routes live under `/api/v1`.
- Never log or label with message text, a caption, a phone number, a chat id in the clear, a QR
  value, a key or a token.

## Tests

Tests live in `tests/`, never inside a crate. Write the test first and watch it fail. Use the fake
`Protocol` from `tests/support`; a test never needs a WhatsApp account. `tests/contract` replays
request/response fixtures and must stay byte-compatible. `tests/drills` is ignored by default.

## Gates

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings -W clippy::pedantic
cargo test --workspace --locked
cargo deny check
cargo fmt --manifest-path fuzz/Cargo.toml --check
cargo check --manifest-path fuzz/Cargo.toml --locked
```

The gate needs Linux: `fastwa-server` links `landlock` and `seccompiler`, which do not build on Windows or macOS. On any other host run it in the gate container, `sh gate/run.sh`, which builds `gate/Dockerfile` (the pinned `rust:1.99.1` with rustfmt, clippy and cargo-deny), mounts the repository and keeps `target` on a Docker volume.

## Docs

A route change updates its page under `docs/api/` in the same commit: purpose in one line, a
request, a success response, every error status and when it happens.

## Commits

Conventional Commits, one per logical change. The author is `fortino22` and nobody else: no co-author
line, no session link and no generated-by line, in commits and in pull request descriptions.
Fetch and rebase on `origin` before the first commit of a session.
