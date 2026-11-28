# Drills

Two drills run against a FastWA container that holds real, paired sessions. A third, the image drill, starts its own container and needs no session. They live in `tests/drills`, are `#[ignore]`, and `cargo test --workspace` skips them.

- **Crash drill** (`crash.rs`): kills the container with `SIGKILL` ten times during inbound traffic and checks that no inbound message is lost.
- **Restart drill** (`restart.rs`): restarts the container with every session connected and checks that memory stays under the limit.
- **Image drill** (`image.rs`): starts the image with the stack file's container flags and checks that core dumps are off and the worker is not dumpable.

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
