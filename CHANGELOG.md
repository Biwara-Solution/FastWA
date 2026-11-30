# Changelog

FastWA follows [semantic versioning](https://semver.org). Every change that needs action from someone
who runs FastWA is listed under **Breaking changes**.

## 1.1.0 (2026-11-30)

### Breaking changes

- The environment variables are renamed and the old names are no longer read. A worker started with
  only the old names refuses to start with a missing `FASTWA_API_KEY` error.

  | Old | New |
  | --- | --- |
  | `WAHA_API_KEY` (and `WHATSAPP_API_KEY`) | `FASTWA_API_KEY` |
  | `WAHA_API_KEY_FILE` | `FASTWA_API_KEY_FILE` |
  | `WAHA_WORKER_ID` | `FASTWA_WORKER_ID` |
  | `WAHA_BASE_URL` | `FASTWA_BASE_URL` |
  | `WHATSAPP_FILES_LIFETIME` | `FASTWA_FILES_LIFETIME` |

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
