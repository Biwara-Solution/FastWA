# Server routes

Liveness, readiness and version. These routes carry no session data.

## GET /ping

Answers while the process runs.

Response `200`:

```json
{"message": "pong"}
```

Errors: none.

## GET /healthz

Liveness for a container health check. It answers `200` as long as the HTTP server runs, sealed or not.

Response `200`:

```json
{"status": "ok"}
```

Errors: none.

## GET /readyz

Readiness. The worker is ready when the store is unsealed.

Response `200`:

```json
{"status": "ready"}
```

| Status | When |
| --- | --- |
| `503` | The store is sealed. Body `{"status": "sealed"}`. Call `POST /api/v2/unseal`. |

## GET /api/server/version

Tells Wavely which engine it is talking to. Wavely accepts any version at or above `2026.6.1`.

Request: no body.

Response `200`:

```json
{
  "version": "2026.11.0",
  "engine": "FASTWA",
  "tier": "CORE",
  "features": [],
  "worker": {"id": "worker-1"}
}
```

`features` lists what this build serves beyond the WAHA subset. Wavely reads it to choose between routes, for example `media.stream` for streamed uploads. `worker.id` is `WAHA_WORKER_ID` or `null`.

Needs `X-Api-Key`. Errors: the ones every keyed route can return, listed in [keys.md](keys.md#errors-on-any-route).
