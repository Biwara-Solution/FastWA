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
