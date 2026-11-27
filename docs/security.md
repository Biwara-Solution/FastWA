# Security

How the worker protects keys, requests and logs. [design.md](design.md#security) holds the full threat table; this page records what the code does.

## Who may call

- The worker listens on a private network only. Every route but `/ping`, `/healthz` and `/readyz` needs `X-Api-Key`.
- The admin key is `WAHA_API_KEY`. It is stored as an Argon2id hash under the id `admin`, replaced at every start, and compared in constant time. The plain key is never written to the database.
- Keys made through the store carry a `fwk_` prefix, a public id and a secret. Only a hash of the secret is stored.
- The check runs Argon2id once per key per 30 seconds. The verified key is held in memory for that time and is never logged.
- A key with scopes is refused with `403`. Scope checks arrive with the `v2/keys` routes.
- Each key gets a token bucket: 100 requests per second sustained, 200 at once, both configurable. A key over its rate gets `429` and `Retry-After`.

## Sealed state

A worker that starts without `FASTWA_MASTER_KEY` is sealed. It has no data key, so it cannot read or write any secret.

- `/ping` and `/healthz` answer `200`. `/readyz` answers `503`.
- `POST /api/v2/unseal` with the admin key delivers the master key. Every other route with a valid key answers `503`. A request with no valid key still answers `401`.
- A wrong master key answers `403` and leaves the worker sealed.

## Request limits

- JSON bodies stop at 1 MB. The body is refused with `413` before it is parsed.
- JSON that nests deeper than 32 levels is refused with `400` before it is parsed.

## Webhook destinations

A session's webhook URL must match `FASTWA_WEBHOOK_ALLOW`, a list of hosts. A URL that does not match is refused with `422`, on create and on update, so a session cannot send events to a host the operator did not name. The refusal does not repeat the URL. See [configuration.md](configuration.md#webhook-allowlist) for the matching rules.

A session name is checked against a fixed pattern before any lookup, so a name in a path cannot reach anything but a session.

The HMAC key and the proxy credentials of a session are encrypted in the store and are never returned by a route.

## Logs

Logs are JSON. A run of eight or more digits is replaced with `[redacted]` in every line, whatever put it there. Code never passes message text, captions, phone numbers, keys or tokens to the logger.
