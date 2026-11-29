# Drills

Two drills run against a FastWA container that holds real, paired sessions. The image drill starts its own container and needs no session. The soak runs 300 fake sessions inside the test process. They live in `tests/drills`, are `#[ignore]`, and `cargo test --workspace` skips them.

- **Crash drill** (`crash.rs`): kills the container with `SIGKILL` ten times during inbound traffic and checks that no inbound message is lost.
- **Restart drill** (`restart.rs`): restarts the container with every session connected and checks that memory stays under the limit.
- **Image drill** (`image.rs`): starts the image with the stack file's container flags and checks that core dumps are off and the worker is not dumpable.
- **Soak** (`soak.rs`): 300 sessions in one in-process worker for hours, with traffic, RSS samples and a heap profile. It needs no WhatsApp account and no Docker on the host. See [Soak](#soak).

A drill never sends a message and holds no phone number in code. The chat id comes from the environment.

## Ban safety

WhatsApp bans numbers for automated outbound traffic and for abnormal reconnect patterns. The drills keep to this:

- Inbound only. The drills call no send route.
- The person sends at most 10 messages, all to their own chat ("Message yourself"), at least 30 seconds apart. The crash drill prompts for one message per round and waits out the 30 seconds before the next prompt.
- Use a spare number paired to a test session, never a number Wavely serves.
- Each round reconnects the session once, so the crash drill reconnects 10 times and the restart drill once per session. Do not run either drill twice within an hour on the same number.

## Setup

1. Start the image with a data volume, a fixed container name, `FASTWA_MASTER_KEY` so it unseals on its own, and `FASTWA_WEBHOOK_ALLOW=host.docker.internal`. Pass `--add-host=host.docker.internal:host-gateway` on Linux.
2. Pair a session through the API. Set its webhook to `http://host.docker.internal:18080/hook` with the event `message` or `message.any`. The drill refuses to run when the session's webhook differs, and it never edits the session, because `PUT` replaces the whole config including the proxy.
3. Wait for the session to reach `WORKING`.

## Environment

| Variable | Default | Meaning |
| --- | --- | --- |
| `FASTWA_DRILL_BASE_URL` | none, required | FastWA's address as the host sees it, for example `http://127.0.0.1:3000`. |
| `FASTWA_DRILL_API_KEY` | none, required | The worker's admin key. |
| `FASTWA_DRILL_CONTAINER` | none, required | The container name or id. |
| `FASTWA_DRILL_SESSION` | none, required for the crash drill | The paired session name. |
| `FASTWA_DRILL_CHAT` | none, required for the crash drill | The chat id of the person's own chat, `<number>@c.us`. Read only from the environment. |
| `FASTWA_DRILL_RECEIVER_PORT` | `18080` | Port of the webhook receiver the drill starts on the host. |
| `FASTWA_DRILL_WEBHOOK_URL` | `http://host.docker.internal:<port>/hook` | The URL the session's webhook must hold, as the container sees it. |
| `FASTWA_DRILL_HUMAN_SECONDS` | `180` | How long a round waits for the person's message. |
| `FASTWA_DRILL_RESTART_SECONDS` | `180` | How long to wait for the worker to come back after a kill or restart. |
| `FASTWA_DRILL_DELIVERY_SECONDS` | `900` | How long to wait after the last kill for every message to reach the receiver. Retries back off up to 5 minutes. |
| `FASTWA_DRILL_RECONNECT_SECONDS` | `600` | Restart drill: how long every session has to return to `WORKING`. |
| `FASTWA_DRILL_RSS_LIMIT_MB` | `384` | Restart drill: the memory limit. |

## Run

```
cargo test -p fastwa-tests --test drills crash -- --ignored --nocapture
cargo test -p fastwa-tests --test drills restart -- --ignored --nocapture
```

Run these on the host that runs Docker, not inside the gate container.

## What the crash drill does

Each of ten rounds:

1. The receiver starts answering `503`, so deliveries cannot finish before the kill and every message sits in the outbox.
2. The drill prints a prompt. The person sends one message to their own chat.
3. The drill polls `GET /api/{session}/chats/{chat}/messages` until a new message id appears. That route reads the recent-ids rows, which the inbound hook writes after the outbox batch, so a visible id means the outbox holds the message.
4. `docker kill -s KILL`, then `docker start`, then a wait for the session to be `WORKING` again.
5. The receiver answers `204` again.

After the tenth round the drill collects ids that appeared after the last restart, then waits for every id it saw to reach the receiver. It fails when:

- an id seen before a kill never arrives at the receiver, which is a loss;
- one inbound message arrives under more than one webhook event id, because the event id is the key Wavely dedupes on and must not change across a crash;
- one event is accepted more than eleven times, the most that ten kills can explain.

Delivery is at least once, so a repeat of the same event id passes, within that bound.

## What the restart drill does

1. Lists the sessions that are `WORKING`. It stops when there are none.
2. Samples `docker stats --no-stream` every 2 seconds in the background.
3. Runs `docker restart` and waits for `/readyz`.
4. Starts every session that is not `WORKING`. A graceful stop keeps the stored status, so sessions that were `WORKING` resume on their own; the drill starts any that did not, the way Wavely's reconcile does.
5. Waits for every session to return to `WORKING`, then fails when the peak sample is over the limit.

`docker stats` reports the container's cgroup memory minus page cache, which is the figure the memory budget is measured against.

## Image drill

`cargo test -p fastwa-tests --test drills image -- --ignored --nocapture` starts the image named by `FASTWA_DRILL_IMAGE` (default `fastwa:dev`) as a throwaway container and removes it at the end. The container gets the flags that [security.md](security.md#container-flags) lists for the stack file: `--ulimit core=0`, `--cap-drop ALL`, `--security-opt no-new-privileges`, `--read-only`, user `10001:10001`, `--pids-limit 256`, a 512 MB memory limit with swap off, and tmpfs mounts for `/scratch` and `/data`. It sets `WAHA_API_KEY` to a fixed fixture value and leaves the store sealed.

It then reads from inside the container with `docker exec`:

1. `/proc/1/limits` and the limits of the `fastwa` process: `Max core file size` must be `0 0`. PID 1 is `tini`, so its line shows the flag Docker applied, which the worker's own `setrlimit` cannot hide.
2. `/proc/<pid>/environ` of `tini` must be readable by the container user, and that of `fastwa` must not. A process that is not dumpable has its `/proc` files owned by root, so the second read is refused. The first read proves the check can tell the two apart.

Run it on the host that runs Docker. When `deploy/wavely-stack.yml` exists, keep its `ulimits`, `cap_drop` and `security_opt` equal to the flags in `start`.

First run, 2026-11-28, against the local `fastwa:dev` image: it passed. `Max core file size` read `0 0` for `tini` and for `fastwa`, `/proc/<pid>/environ` of `tini` was readable and that of `fastwa` answered `Permission denied`.

## Soak

`soak.rs` starts the real store, routes, session loop and webhook sender in the test process, with the fake `Protocol` from `tests/support` in place of whatsapp-rust. whatsapp-rust's mock server is a private image, so the soak does not use it. It creates 300 sessions through `POST /api/sessions`, each with a webhook to a receiver inside the test, then runs three kinds of traffic until `FASTWA_SOAK_SECS` pass:

- inbound messages, spread round-robin over all sessions at `FASTWA_SOAK_INBOUND_PER_SEC`;
- `POST /api/sendText` with a fresh `Idempotency-Key`, at `FASTWA_SOAK_SENDS_PER_SEC`;
- one webhook per inbound message, delivered by the real sender to the receiver.

A sampler thread reads `VmRSS` from `/proc/self/status` every `FASTWA_SOAK_SAMPLE_SECS` and appends `elapsed_secs,rss_kb,injected,received,sent` to `soak-rss.csv`. After the traffic stops, the test waits up to 5 minutes for every event to arrive, then fails when:

- RSS grew more than 10% between the first samples after the warm-up and the last ones (mean of up to 10 samples each);
- an inbound event never reached the receiver, or reached it twice. Message ids are `M<sequence>` per session, and the receiver tracks the next expected sequence per session, so its memory does not grow with the run;
- a send answered anything but 201, or the fake protocol saw a different number of sends than the API acknowledged.

The fake protocol never answers a send with an error, so retry and resend paths are not covered. Because the fake replaces the library, the library's per-client caches are not exercised. Per-session memory of the real library, and traffic from real numbers, come from the canary `fastwa1`, which is already running.

| Variable | Default | Meaning |
| --- | --- | --- |
| `FASTWA_SOAK_SECS` | `21600` | How long traffic runs. |
| `FASTWA_SOAK_SAMPLE_SECS` | `30` | RSS sampling interval. |
| `FASTWA_SOAK_WARMUP_SECS` | the smaller of `3600` and a quarter of `FASTWA_SOAK_SECS` | Samples before this are ignored by the growth check. A 6 hour run uses the plan's hour one. |
| `FASTWA_SOAK_INBOUND_PER_SEC` | `20` | Inbound messages per second across all sessions. |
| `FASTWA_SOAK_SENDS_PER_SEC` | `5` | API sends per second across all sessions. |
| `FASTWA_SOAK_OUT` | `.` | Directory for `soak-rss.csv`, `dhat-heap.json` and `soak-heap-owners.csv`. |

### Run

Build in release, so RSS is not that of an unoptimised build. The root profile links with LTO, which needs more memory than most laptops give a build, so turn it off for the soak:

```
CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16   cargo test --release -p fastwa-tests --test drills --no-run
```

Then run the binary it prints, inside the memory and CPU limits of a worker:

```
docker run --rm --memory 1g --cpus 2 -v <out dir>:/out -e FASTWA_SOAK_OUT=/out   -e MALLOC_ARENA_MAX=2 -e FASTWA_SOAK_SECS=3600 <image holding the binary> <binary> --ignored --nocapture soak
```

The test prints lines starting `SOAK` with the RSS at each stage, the megabytes per session, and the event counts.

### Heap profile

Build with `--features dhat-heap` and `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`. That installs `dhat` as the global allocator of the `drills` test target only, which needs no unsafe code. When the traffic stops, the test writes `dhat-heap.json`, then groups the bytes still live by the innermost stack frame in our own code and prints the top 15 owners, also in `soak-heap-owners.csv`. dhat slows the process several times over and adds its own bookkeeping, so take RSS from a run without it and the owners from a run with it, at a lower rate and for a few minutes.

## Start time on a large store

The worker opens its store with `PRAGMA quick_check(1)`, which reads the database header and the first page only, and runs the full `PRAGMA integrity_check` in a background task after the listeners are up (a failure is logged at `error` as `the store failed its full integrity check`). `fastwa restore` still runs the full check before it replaces a store.

Drill: take a snapshot from a worker that has run the soak for 7 days, or grow a test store to the size of one (a few GB of `recent_messages`, `sends` and a full outbox), restore it onto a scratch volume and time the start with `time docker run ... fastwa` until `/healthz` answers. The start must stay inside the design's 10 minutes; the log line above arrives later and says whether the file is sound. Record the file size and the time here when the drill is run on a real worker's snapshot.

## Restore drill

Monthly, on a canary number: take a snapshot with `GET /api/v2/backup`, send ten messages from the canary, then `fastwa restore` the snapshot onto a scratch volume with the same master key, start that worker, unseal it, and send one probe from the restored session to a phone you hold.

Pass rule: the probe arrives and decrypts, the session is `WORKING` without a new QR, and the next ten sends all arrive. Record the date, the snapshot age and the result in [spikes.md](spikes.md) under S6; the first `PASS` line closes S6 and removes the `unproven` note from [operations.md](operations.md#restore-from-a-backup). A decrypt failure after an old snapshot is the key-reuse risk: record the age and file it in [open-work.md](open-work.md).
