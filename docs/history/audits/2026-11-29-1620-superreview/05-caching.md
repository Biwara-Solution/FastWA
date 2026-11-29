# Caching — 2026-11-29 16:20

> **Generated** 2026-11-29 local
> **Commit** 98e1543 on `development` (base `origin/main`) · working tree clean
> **Scope** 15 of 18 domains (Frontend, Client delivery, AI integration not applicable) · **Skill** superreview · 13 domains on `opus`, 2 domains plus reconcile, verify and writing on `sonnet` after the opus limit was reached

## Summary

Two caches exist: the Signal-state LRU in `fastwa-store` and the verified-key cache in `fastwa-server`. The key cache is sound. The Signal LRU has a fill race, is populated by every write regardless of kind, is updated by the awaiting caller rather than by the commit, and has a fixed budget that no setting or metric reaches.

## Findings

### C-01 — The Signal cache's miss-fill guard is checked outside the cache lock and is one counter for all sessions

- **Severity:** medium · **Effort:** S · **Confidence:** plausible · **Kind:** defect · **Status:** new
- **Fingerprint:** `C3:crates/fastwa-store/src/signal.rs:SignalState::get`
- **Evidence:** crates/fastwa-store/src/signal.rs:160-174, crates/fastwa-store/src/signal.rs:186-193, crates/fastwa-store/src/lib.rs:54, crates/fastwa-store/src/lib.rs:91-97, crates/fastwa-store/src/outbox.rs:228-231, crates/fastwa-server/src/auth.rs:86-108
- **Cost:** two problems on one guard. (1) Race: a reader evaluates `generation == self.signal_generation()` at signal.rs:170 with no lock held, then takes the cache lock separately at :172. Between the two, a writer can commit, bump the generation and run `cache_after_write` (insert of the new value, or `remove` for a `Delete`); the reader then inserts the value it read before that commit. The cache now serves a superseded Signal session record, a resurrected one-time prekey or a deleted pending-inbound row until LRU eviction or restart, while SQLite holds the truth. A stale `session` record gives the peer's next message a bad-MAC decrypt failure. (2) Efficiency: `signal_generation` is one `AtomicU64` for the whole worker, bumped by every `apply`, `commit` and `commit_held` of every session, so with 150-300 sessions exchanging traffic almost every miss that overlaps any write anywhere is discarded instead of filled, and hot keys keep going to SQLite plus AES-GCM open. The auth cache already does this correctly: `remember` compares the generation under the map lock and `forget` bumps under it (auth.rs:90-105).
- **Fix:** move the comparison and the insert under one `signal_cache()` guard, and bump the generation inside the same guard in `cache_after_write`, `clear` and the import (as `AuthState` does). Better: keep the generation per entry or per session (e.g. a per-session counter map, or an "insert only if absent and no write to this id since the read started" tombstone set inside `ByteLru`), so one session's writes do not suppress another's fills.
- **Guard:** a test in `tests/store/signal_state.rs` that interleaves a `get` miss with an `apply` of the same key through a fake reader delay (or a loom/model test of `ByteLru` plus generation) and asserts the cache returns the committed value; plus a fill-rate assertion with concurrent writes on another session.
- **Settle:** whether whatsapp-rust 0.7.0 can issue a backend `get` and an `apply` for the same key concurrently (per-address locking in `SignalStoreCache`); the code race itself is confirmed by reading, the impact depends on that.

### C-02 — Every write populates the LRU, so write-mostly kinds evict the Signal records it exists for

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `C8:crates/fastwa-store/src/signal.rs:cache_after_write`
- **Evidence:** crates/fastwa-store/src/signal.rs:136-149, crates/fastwa-whatsapp/src/backend.rs:365-384, crates/fastwa-whatsapp/src/backend.rs:413-440, crates/fastwa-whatsapp/src/backend.rs:582-628, crates/fastwa-whatsapp/src/backend.rs:44, crates/fastwa-store/src/signal.rs:177-184
- **Cost:** `cache_after_write` inserts every `Put` regardless of kind. `sender_key_device` is never read through `get` (only `list`, which bypasses the cache: backend.rs:418, :450), so its entries are pure budget waste. `sent_message` is written on every outbound send (up to 4,096 rows per session, the serialized message) and read only by `take_sent_message` on a retry receipt; `mutation_mac` arrives in app-state-sync bursts of thousands; `msg_secret` and `pending_inbound` are read rarely. A broadcast or a first app-state sync therefore pushes the hot `session`, `identity`, `sender_key` and `device_list` entries out of the 64 MB budget, and the next message for each contact pays a SQLite read plus AES-GCM open on the async path. It also keeps outbound message payloads resident in process memory for no read.
- **Fix:** cache on write only the kinds read through `get` on the hot path (`session`, `identity`, `sender_key`, `signed_prekey`, `device_list`, `lid`/`pn_lid`, `sync_key`); for the rest, `remove` on write instead of `insert`, so the entry is filled on first read if ever. A `&'static [&str]` allow-list next to `cache_after_write` is enough.
- **Guard:** a test that writes 4,096 `sent_message` rows after caching one `session` record and asserts the `session` record is still a hit (budget sized so the payloads alone would evict it).

### C-03 — The 64 MB Signal cache budget is a constant sized for a 2 GiB worker and is invisible in /metrics

- **Severity:** medium · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `C6:crates/fastwa-store/src/lib.rs:SIGNAL_CACHE_BYTES`
- **Evidence:** crates/fastwa-store/src/lib.rs:43, crates/fastwa-store/src/lib.rs:60-62, crates/fastwa-server/src/main.rs:136, crates/fastwa-store/src/lib.rs:99-102, crates/fastwa-server/src/metrics.rs:52-135, crates/fastwa-server/src/resources.rs:37-45, docs/design.md:243, crates/fastwa-core/src/capacity.rs:6, docs/configuration.md:7-32
- **Cost:** design.md:243 budgets 64 MB of key cache inside a 2 GiB worker; production runs fastwa1/fastwa2 at 384M each (Wavely `deploy/wavely-stack.yml:351`, `:401`). The LRU never shrinks and is anonymous memory, so once traffic fills it, 64 MB plus map overhead (two maps, `Arc<str>` keys, 96 B estimated per entry) is about 17% of the container and counts fully toward the 80% high-water mark (`resources.rs` subtracts only `inactive_file`), i.e. it can make a worker refuse new sessions with memory it could release. `Store::open` hard-codes the budget, `docs/configuration.md` has no setting, and `signal_cache_bytes()` is read only by tests, so neither its fill nor its hit rate can be seen on the production workers where open-work says the memory figures must be read. Cost found the same constant as a sizing risk: it is 17% of the limit and 21% of the 80% admission mark on the 384M workers, so a full cache crowds out sessions.
- **Fix:** read the budget from a `FASTWA_SIGNAL_CACHE_BYTES` setting (default scaled to the cgroup limit, e.g. 8% of `memory.max`), document it in `docs/configuration.md`, and export `fastwa_signal_cache_bytes` plus hit/miss counters in `metrics.rs`.
- **Guard:** a metrics test asserting the three series exist; a config test for the setting's default and bound.
- **Also seen by:** cost, system design.

### C-04 — Cache coherence runs in the awaiting caller after the commit, so a dropped future leaves a stale entry

- **Severity:** medium · **Effort:** M · **Confidence:** plausible · **Kind:** defect · **Status:** new
- **Fingerprint:** `C3:crates/fastwa-store/src/writer.rs:Writer::write`
- **Evidence:** crates/fastwa-store/src/writer.rs:44-66, crates/fastwa-store/src/writer.rs:105-115, crates/fastwa-store/src/signal.rs:186-193, crates/fastwa-store/src/outbox.rs:244-250, crates/fastwa-whatsapp/src/inbound.rs:128-160, crates/fastwa-server/src/sessions.rs:232-240
- **Cost:** the writer thread commits the job whether or not anyone still awaits the oneshot; the cache update (`bump_signal_generation` + `cache_after_write`) runs only if the caller's future survives past `self.write(...).await`. A session loop aborted by `reap` (`handle.abort()`), a library task dropped on `BotHandle::shutdown`, or any timeout around a store call drops the future after the commit: SQLite has the new value or the delete, the `ByteLru` keeps the old one, and the next start of that session in the same process reads it. Concretely `commit_inbound_with` deletes `pending_inbound` rows through `commit_held` (inbound.rs:131-160); the same rows were cached on write by `store_pending_inbound`, so a cancelled commit leaves a pending-inbound entry the database no longer has.
- **Fix:** apply the cache mutation from the writer's completion closure (it already receives `committed` at writer.rs:52) — pass the plaintext ops into the job and update `signal_cache` there, so the cache follows the commit, not the caller. Alternatively, evict the affected ids before sending the job and never insert after, accepting a miss.
- **Guard:** a test that starts `Store::apply`, drops the future after the job is queued (e.g. `select!` with an immediately-ready branch after a yield), then asserts `get` returns the committed value.
- **Settle:** whether whatsapp-rust 0.7.0 cancels in-flight backend calls on `BotHandle::shutdown`/abort; `reap` aborting the core session loop is confirmed (sessions.rs:233).

### C-05 — `remove_prefix` scans every cache entry under a std mutex on the async path

- **Severity:** low · **Effort:** S · **Confidence:** confirmed · **Kind:** debt · **Status:** new
- **Fingerprint:** `C8:crates/fastwa-store/src/cache.rs:ByteLru::remove_prefix`
- **Evidence:** crates/fastwa-store/src/cache.rs:81-91, crates/fastwa-store/src/signal.rs:144-146, crates/fastwa-whatsapp/src/backend.rs:400-405, crates/fastwa-whatsapp/src/backend.rs:441-446, crates/fastwa-whatsapp/src/backend.rs:463-468
- **Cost:** every `DeletePrefix` (group sender-key device reset, mutation-MAC clear, `clear_all_sender_key_devices`) and every session `clear` walks the whole `HashMap` of the worker's cache — on the order of 10^5 entries at a full 64 MB — while holding the `std::sync::Mutex` that every Signal `get` of all sessions needs, inside a tokio worker thread.
- **Complexity:** O(E) per prefix delete, E = cache entries across all sessions (≤ budget / ~200 B) → O(log E + k), k = entries under the prefix.
- **Fix:** key `entries` with a `BTreeMap<Arc<str>, Entry>` (or keep a sorted index) and delete by `range(prefix..)` while the key starts with the prefix.
- **Guard:** a test with a large populated cache asserting a prefix delete touches only its prefix (count of visited entries via a test hook), or a criterion bench in `tests/capacity`.

## Noted, lower value

- Negative Signal lookups are never cached (only `Some` fills, signal.rs:169); misses are driven by first contact from new peers and are a cheap PK read, so not worth a negative tier — crates/fastwa-store/src/signal.rs:169-173.

- `ByteLru::get` copies the value out of `Zeroizing` into a plain `Vec` (cache.rs:46), so cached key material leaves zeroizing memory on every hit; for Access/secrets, not caching — crates/fastwa-store/src/cache.rs:46.

- Cache keys hold plaintext JIDs (`row_id`, signal.rs:27-29) while the database seals values and hashes chat ids elsewhere; in-process only — crates/fastwa-store/src/signal.rs:27-29.

- Served inbound files carry no `Cache-Control: no-store` (pairing does); server-to-server on an internal network today — crates/fastwa-server/src/files.rs:246-250.

## Probed and clean

- C1 — design.md:84 documents the one shared LRU; auth TTL/capacity constants are in auth.rs:21-25 and the 30 s window is recorded in docs/open-work.md:5-6. Key families are one (`session\0kind\0key`). Budget/config gap filed as C-03.

- C2 — every `signal_state` writer updates or evicts the LRU: `apply` (signal.rs:186-193), `clear` (:196-207), `commit`/`commit_held` (outbox.rs:228-231, :247-250), import (moves.rs:188-189). `rotate_master_key` re-seals without changing plaintext, so cached values stay right. Store `delete` (sessions.rs:349-358) follows `SignalState::clear` in `confirm` (server moves.rs:105-106) and logout clears via protocol.rs:283. Key cache: revoke and rotate call `forget` (server keys.rs:146, :174); no scope-edit route exists.

- C4 — a cold Signal key costs one PK read plus one AES-GCM open; key-cache misses cost one PK read plus an HMAC (store keys.rs:208-257), with no shared expiry instant beyond per-entry 30 s. Cheap recompute.

- C5 — API-key misses are bounded by the per-peer failure limit (auth.rs:110-115) and cost an HMAC, not Argon2.

- C7 — one process, one store per worker; the library tier sits in front of `ByteLru` and every write passes through it first, so invalidation is in-process and ordered. The double holding of the same bytes is tracked (Excluded).

- C9 — both caches are read-through over SQLite; a miss reads the database, never "does not exist". The key cache never answers for a key in rotation grace (auth.rs:87-89).

- C10 — 30 s key TTL is a safety net behind `forget`, recorded in open-work; the Signal LRU has no TTL by design (write-through, budget-bounded).

- C11 — row ids are `session\0kind\0key`; session names are `[A-Za-z0-9_-]` (domain.rs:75) and library keys use `\u{1f}` (backend.rs:45), so prefixes cannot collide across sessions or kinds (`sender_key` vs `sender_key_device` are NUL-terminated). In-process only, so no shape versioning across deploys is needed.

- C12 — both caches are in-process; a poisoned mutex is recovered (`lib.rs:85-89`, `auth.rs:48-50`); nothing can time out.

## Not applicable

- C12 timeouts/counters for a remote cache — no cache server; Redis/memcached absent.

- HTTP response caching / client tiers — no browser client; only consumer is Wavely's backend.
