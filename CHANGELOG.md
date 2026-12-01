# Changelog

FastWA follows [semantic versioning](https://semver.org). Every change that needs action from someone
who runs FastWA is listed under **Breaking changes**.

## 2.0.0 (2026-12-01)

### Breaking changes

- Every route moves under `/api/v1`. `POST /api/sendText` becomes `POST /api/v1/sendText`, and the
  routes that lived under `/api/v2` change the same way: `/api/v2/keys` becomes `/api/v1/keys` and
  `/api/v2/unseal` becomes `/api/v1/unseal`. `/ping`, `/healthz` and `/readyz` stay where they are.
  Request and response bodies do not change.
- The old paths are gone. A request to an unprefixed `/api` path or to `/api/v2` answers `404`.
- A path that is not a route answers `404`. The `501` answer for routes FastWA does not provide is
  removed, together with its list.
- `media.url` in webhook events starts with `/api/v1/files/`. A link already delivered with
  `/api/files/` stops working. An event still queued with the old link is delivered as it is, and its
  file is still shortened after delivery.
- The session names `import`, `keys` and `sends` are reserved, because `POST /api/v1/sessions/import`
  and the routes under `/api/v1/keys` and `/api/v1/sends` share the first path segment with
  `/api/v1/{session}`. Delete a session with one of these names, and create it again under another
  name, before the upgrade.

## 1.1.0 (2026-11-30)

### Breaking changes

- The environment variables are renamed to `FASTWA_API_KEY`, `FASTWA_API_KEY_FILE`,
  `FASTWA_WORKER_ID`, `FASTWA_BASE_URL` and `FASTWA_FILES_LIFETIME`, and the old names are no longer
  read. A worker started with only the old names refuses to start with a missing `FASTWA_API_KEY`
  error.

### Added

- Groups: `POST /api/sendText` and `POST /api/sendImage` reach a group chat id, a group text message
  arrives as a `message` and `message.any` webhook event with `payload.participant`,
  `GET /api/{session}/groups/{chat}/participants/v2` lists the members, and
  `GET /api/{session}/lids/pn/{phone}` finds the LID of a phone number. A scoped key may list a group
  id as a recipient. See [docs/api/groups.md](docs/api/groups.md).

### Security

- `curve25519-dalek` 5.1.0 closes RUSTSEC-2026-0620.

### Changed

- The documentation describes FastWA on its own terms. The build plan, the design notes and the
  spike workspace are removed.

## 1.0.2 (2026-11-29)

- Logout waits up to 10 seconds for the connection, then sends the unlink request. When the
  connection is not there it answers `502` and keeps the session keys, so the phone does not keep a
  device that FastWA believes is gone.

## 1.0.1 (2026-11-29)

- Logout unlinks the device from the phone and clears the session's state.
- SQLite keeps its scratch space in memory, so the worker runs on a read-only filesystem.

## 1.0.0 (2026-11-28)

The first production release.

## 0.1.0 (2026-11-28)

The first tag.
