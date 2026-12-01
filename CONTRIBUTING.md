# Contributing to FastWA

Thank you for helping. FastWA is maintained by [Biwara Solution](https://biwarasolution.com); issues
and pull requests from anyone are welcome.

## Reporting a problem

WhatsApp changes without notice, so reports from real use are the most useful thing you can send. Open
an [issue](https://github.com/Biwara-Solution/FastWA/issues) with:

- the FastWA version (the image tag or the commit) and how you run it;
- the request you made and the answer you got (status and body);
- what you expected, with a link to the page in [docs/api](docs/api) that says so.

Never paste an API key, the master key, a QR value, a pair code, a webhook secret, a phone number or
message text. Security problems go to [SECURITY.md](SECURITY.md), not to an issue.

## Making a change

1. Fork the repository and branch from `development`.
2. Keep the change focused: one feature or one fix per pull request.
3. Write the test first and watch it fail. Tests live in `tests/`, one folder per feature, and use the
   fake `Protocol` from `tests/support`: a test never needs a WhatsApp account. `tests/contract` holds
   request and response fixtures that must stay byte-identical.
4. Run the checks (CI runs the same four on every pull request):

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic
   cargo test --workspace
   cargo deny check
   ```

   The tests start a server and use landlock and seccomp, so run them on Linux. Docker works on any
   host.
5. A route change updates its page under [docs/api](docs/api) in the same commit: the purpose in one
   line, a request, a success response, and every error status with when it happens.
6. Add a line to [CHANGELOG.md](CHANGELOG.md). A breaking change goes under **Breaking changes**.
7. Use [Conventional Commits](https://www.conventionalcommits.org) and open a pull request that says
   what changed and why.

## House rules

These keep FastWA safe to put in front of real accounts:

- **Send at most once.** A send under an `Idempotency-Key` never goes out twice, and a send whose
  outcome is unknown says so instead of guessing.
- **Nothing private in logs or labels.** No message text, caption, phone number, chat id, QR value, key
  or token, in a log line, a metric label or an error message.
- **Keep the layers.** Only `fastwa-whatsapp` imports whatsapp-rust, and only `fastwa-store` imports
  rusqlite. Use cases depend on the traits in `fastwa-core::port`, never on an adapter.
- **No `unsafe`.** Every crate has `#![forbid(unsafe_code)]`. No `unwrap` or `expect` outside `tests/`.
- **Errors are typed.** One `thiserror` enum per module, mapped to an HTTP status in one place in
  `fastwa-server`.
- **No comments in source.** Names carry intent; a reason that needs words goes in `docs/`.
- **Dependencies are pinned** in `Cargo.lock` and must pass `cargo deny check`. Prefer the standard
  library or a crate already in the lock file over a new one.

## License

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE), the
license of the project.
