# Decisions

Decisions taken after the first build. They are numbered from D8 because D1 to D7 lived in the build-era design page, removed on 30 November 2026. Each one names the
finding of the 2026-11-29 superreview that raised it (the report was settled and removed; the ledger of
fingerprints is [history/audits/superreview-ledger.md](history/audits/superreview-ledger.md)).

## D8 Resource budget derived from the container limit (Y-02, C-03)

- **Context:** ffmpeg runs inside the worker's cgroup with a 128 MiB scratch tmpfs charged to it, and the design's budget assumed 2 GiB while the stack ran 384M.
- **Options:** leave it; raise the container and stop; derive limits from the cgroup; move ffmpeg to its own service.
- **Chosen:** admission by headroom (`Capacity::admits_conversion`, 192 MiB of ffmpeg memory plus 128 MiB of scratch free, else `503`) and a signal cache of 8% of the limit between 8 and 64 MiB. The container sizes in [configuration.md](configuration.md#container-size) are computed by the code and held to the page by a test.
- **Consequences:** a 384 MiB worker holds 82 sessions and never converts; 300 sessions with conversion need 1600 MiB. The library's per-session memory is still the design's 3 MiB until production confirms it.

## D9 Bounded inbound downloads (R-03)

- **Chosen:** one worker-wide semaphore of 8 around the download, the timeout starting when the permit is granted. Per-session limits alone were rejected: 300 sessions times one is still 300.

## D10 A conversion lane of its own (Y-01)

- **Chosen:** a one-slot lane outside the four media slots that answers `429` with `Retry-After: 30` when busy. An asynchronous job API was rejected because Wavely's adapter and the WAHA contract expect a synchronous answer, and `/api/v1/sends/{key}` already covers a timeout.

## D11 The design record says what runs (K-03, K-06, K-07, K-08, K-09, K-10)

- **Chosen:** record what runs rather than build what the design named. Writer fairness and a nightly image drill are in [open-work.md](open-work.md); send pacing was built (D18). The plan is a history page. Pending sends are `unknown` after a crash unless `FASTWA_RESEND_PENDING=true`. The allocator is glibc with two arenas, chosen by the soak.

## D12 The database target in phases (D-01 to D-09, E-02, M-01, G-06)

- **Context:** no table had a foreign key, a CHECK or a unit in a column name, a deleted session left its keys behind, and compaction scanned the outbox every minute.
- **Chosen:** the target of the report, one migration per phase: indexes and statement fixes (0017), orphan clean-up (0018), the small tables (0019), `signal_state` (0020), `sends` (0021), `outbox` (0022), `recent_messages` by expand and contract (0023, swapped by the hourly sweep after 7 days, or at once when its old table is empty at start) and `inbound_files` (0024). `PRAGMA foreign_keys` is on for every connection; `auto_vacuum` is `INCREMENTAL`. The shipped migrations are pinned by SHA-256.
- **Consequences:** a delete is one write that cascades; a migration cannot be undone by swapping the image back, so [Upgrade a worker](operations.md#upgrade-a-worker) says to snapshot first. `api_keys.kind` (a column in place of the empty-salt sentinel) was left out: it changes no behaviour and touches the key check.

## D13 A session's proxy follows the webhook allowlist (T-02)

- **Chosen:** loopback, link-local and metadata addresses are refused for a proxy, when the session is saved and when the worker dials, with the same exceptions as webhooks. A separate `FASTWA_PROXY_ALLOW` was rejected as a second list to keep in step.

## D14 The MCP HTTP transport has its own bearer (T-03)

- **Chosen:** `FASTWA_MCP_BEARER`, required in `http` mode and refused when equal to `FASTWA_API_KEY`.

## D15 The admin key must be 32 characters (T-04)

- **Chosen:** refuse a shorter `FASTWA_API_KEY` at start. Stripping the hash from each snapshot was rejected: the restore path relies on the admin row, and a key that resists an offline guess protects every copy of the file.

## D16 Master-key rotation is a route (K-02)

- **Chosen:** `POST /api/v1/master-key/rotate`, admin only, the rewrap and its audit row in one commit. Correcting the design to say rotation is not offered was rejected: the store had the code and the design promised it.

## D17 Dead letters expire (E-02)

- **Chosen:** 7 days from the move, deleted by compaction, with an audited discard route. Counting dead-letter bytes toward the outbox cap was not built: the expiry bounds the table.

## D18 Send buckets per key and session (S-04)

- **Chosen:** 5 sends a second with a burst of 20 per (key, session), beside the key's own bucket as the ceiling. Wavely's dispatcher stays the real pacer.

## D19 Audit rows commit with the change (O-06)

- **Chosen:** store methods take an `AuditNote` and insert the row in the same writer job. A backup export still writes its row first, because the snapshot is streamed afterwards.

## D20 Presence is a hint (E-03)

- **Chosen:** a `presence.update` has no chat lane and is dropped when it is 30 seconds old at delivery.

## D21 A replaced stream is terminal (R-04)

- **Chosen:** `stream_replaced` ends the session `FAILED` without a retry, and the reconnect backoff restarts only after 60 seconds of connection. Whether whatsapp-rust stops reconnecting by itself is unverified; this does not depend on it.

## D22 The client version is compiled in (K-12)

- **Chosen:** amend design R9 rather than add a setting; `FastwaClientOutdated` alerts and the runbook says to ship a new image.

## D23 The restore is unproven for sending (K-01)

- **Chosen:** say so in the runbook, add a probe step and a monthly restore drill, and track spike S6 in [open-work.md](open-work.md). Whether to fast-forward counters after a restore waits for S6.

## D24 CI is gated, locked and pinned (B-01 to B-06, I-01 to I-04, M-02, M-03)

- **Chosen:** `--locked` everywhere, actions pinned to commits, Trivy pinned to a digest and run against the digest that was pushed, the release gated on the checks through `workflow_call` and on the tag being on `main`, native arm64 runners, the nightly fuzz only when code changed. The ffmpeg tarball is still fetched from its upstream URL at build; mirroring it needs a release asset this repository does not have, so the image build in `checks.yml` is the guard that notices the day the URL fails ([open-work.md](open-work.md)).
