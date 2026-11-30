## What changes and why

<!-- One feature or one fix per pull request where you can. -->

## Docs touched

<!-- The docs/api pages this change updates, if it changes a route. -->

## Checklist

- [ ] The test was written first and failed before the change
- [ ] Tests use the fake `Protocol`; no WhatsApp account is needed
- [ ] `cargo fmt`, `cargo clippy -- -D warnings -W clippy::pedantic`, `cargo test --workspace` and `cargo deny check` pass
- [ ] No message text, phone number, chat id, QR value, key or token in a log, label or error
- [ ] A route change updates its page under `docs/api/`
- [ ] `CHANGELOG.md` updated (breaking changes under **Breaking changes**)
