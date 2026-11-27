# Open work

- `tests/support/fakes.rs`: `WebhookSink` records bodies in memory and does not serve HTTP. Task 1.16
  replaces it with an in-process HTTP server that also records headers and can answer with a chosen
  status.
- `fastwa-store` keys: Argon2 parameters are the crate defaults and are not stored per key. Raising
  them needs a `params` column and a rehash on the next successful verify.
- `fastwa-store` keys: `verify_api_key` runs Argon2 on every call. Task 1.11 must cache verified keys
  for a short time so a request does not cost a hash.
- `fastwa-store` reads: one read connection behind a mutex, used from async code. Replace it with a
  small pool or `spawn_blocking` if read concurrency shows up in the soak test.
- `fastwa-store` keys: an empty session list on a key is stored as given. Task 2.10 decides whether
  empty means every session or none.

- `fastwa-core::sessions::Sessions::run` reads protocol events for the lifecycle only. QR values,
  pair codes and inbound messages are dropped inside the loop. Task 1.13 (pairing) and task 1.14
  (outbox) must give `run` a sink for them before they can serve or store those events.
- `Sessions::run` leaves cancellation to the caller: the server spawns it, aborts the task, then
  calls `Sessions::stop`. A ban reaches the loop as `ProtocolEvent::LoggedOut`, so the adapter in
  task 1.8 must map a ban to that event with its reason.
