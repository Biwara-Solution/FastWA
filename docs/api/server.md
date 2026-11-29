# Server routes

Liveness, readiness, version, load and metrics. These routes carry no session data.

## GET /ping

Answers while the process runs.

Request: no body.

Response `200`:

```json
{"message": "pong"}
```

Errors: none.

## GET /healthz

Liveness for a container health check. It answers `200` while the HTTP server runs, the store's writer thread runs and the background tasks (the webhook sender and the capacity watcher) run, sealed or not. When one has ended it answers `503` with `{"status": "failing", "writer": <bool>, "stopped": [names]}`, so the container restarts instead of staying healthy with a dead writer.

The image's `HEALTHCHECK` runs `fastwa healthcheck`. It sends this request over a plain TCP connection to the address of `FASTWA_BIND`. A bind on `0.0.0.0` is dialed at `127.0.0.1` and a bind on `::` at `::1`; any other bind address is dialed as it is. It reads only the status line and the headers, waits at most 3 seconds to connect and 3 seconds for each read, and exits `0` on a `200` and `1` on anything else, with the reason on standard error. It needs no other variable, so it works on a worker that started sealed.

Request: no body.

Response `200`:

```json
{"status": "ok"}
```

| Status | When |
| --- | --- |
| `503` | The writer thread or a background task has ended. |

## GET /readyz

Readiness. The worker is ready when the store is unsealed, it is not shutting down, and it is under its memory and disk high-water marks.

Request: no body.

Response `200`:

```json
{"status": "ready"}
```

| Status | When |
| --- | --- |
| `503` | The store is sealed. Body `{"status": "sealed"}`. Call `POST /api/v2/unseal`. |
| `503` | The worker got `SIGTERM` and is draining. Body `{"status": "draining"}`. |
| `503` | Memory use is at 80% of the limit or more, or the disk is at 85% or more. Body `{"status": "full"}`. See [GET /api/v2/server/load](#get-apiv2serverload). |

## GET /api/v2/server/load

Reports what the worker holds and whether it takes new sessions. Wavely reads it to place sessions.

Request: no body.

Response `200`:

```json
{
  "sessions": {"STOPPED": 2, "STARTING": 0, "SCAN_QR_CODE": 0, "WORKING": 1, "FAILED": 0},
  "rssBytes": 52428800,
  "memory": {"usedBytes": 1073741824, "limitBytes": 2147483648, "usedPercent": 50},
  "disk": {"usedBytes": 4294967296, "limitBytes": 21474836480, "usedPercent": 20},
  "accepting": true,
  "acknowledging": true,
  "draining": false
}
```

`memory` is the container's memory use without reclaimable page cache, against the container limit from cgroup v2 `memory.max`. Without a cgroup v2 limit it is the host's use against its total memory, read from `/proc/meminfo`. `disk` is the filesystem that holds `FASTWA_DATA_DIR`. `rssBytes` is the worker process's resident set.

| Field | Meaning |
| --- | --- |
| `accepting` | `false` when memory is at 80% of the limit or more, the disk is at 85% or more, or the worker is draining. `POST /api/sessions` answers `503` while it is `false`. Running sessions are not touched. |
| `acknowledging` | `false` when the disk is at 95% or more. The worker then stops acknowledging inbound messages, so WhatsApp holds them until space is free. |
| `draining` | `true` after `SIGTERM`. |

The worker re-reads its usage every 5 seconds and on every call to this route, `/readyz` and `POST /api/sessions`.

Needs `X-Api-Key`. Errors: the ones every keyed route can return, listed in [keys.md](keys.md#errors-on-any-route), and:

| Status | When |
| --- | --- |
| `500` | The worker cannot read its memory, disk or process stats. |

## GET /api/server/version

Tells Wavely which engine it is talking to. Wavely accepts any version at or above `2026.6.1`.

Request: no body.

Response `200`:

```json
{
  "version": "2026.11.0",
  "engine": "FASTWA",
  "tier": "CORE",
  "features": ["media.stream"],
  "worker": {"id": "worker-1"}
}
```

`features` lists what this build serves beyond the WAHA subset. Wavely reads it to choose between routes, for example `media.stream` for streamed uploads. `worker.id` is `WAHA_WORKER_ID` or `null`.

Needs `X-Api-Key`. Errors: the ones every keyed route can return, listed in [keys.md](keys.md#errors-on-any-route).

## GET /metrics

Prometheus metrics in the text format. They are served on `FASTWA_METRICS_BIND` (default port 9090), not on the API port, and need no key. Keep that port on the private network. Series and alerts are listed in [operations.md](../operations.md#metrics-and-alerts).

Request: no body.

Response `200`, `Content-Type: text/plain; version=0.0.4`:

```
# HELP fastwa_sealed 1 while the store waits for the master key.
# TYPE fastwa_sealed gauge
fastwa_sealed 0
```

It answers while the worker is sealed. No series carries a session name, chat id, phone number or key.

| Status | When |
| --- | --- |
| `500` | The worker cannot read the session list or its process stats. |
