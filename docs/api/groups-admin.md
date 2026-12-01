# Groups

Create and read groups, change them, and manage who is in them. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

Every route needs a session in status `WORKING`, and waits up to 10 seconds for a `STARTING` session. A session that does not exist or is `STOPPED` answers `404`. A group id in the path ends in `@g.us`, and a scoped key needs the group id, without `@g.us`, in its `recipients` (see [keys.md](keys.md)).

A scoped key reads groups with `groups:read` and changes them with `groups:write`. Routes that name a group in the path answer `403` when the group is not in the key's `recipients`.

Every route answers `422` for a field that is missing or not valid or for a session that is not `WORKING` after the wait. It answers `502` when WhatsApp refuses the request or the connection fails. A refusal that is not a connection error, for example a group the session is not in or an action the session is not an admin for, answers `502`.

Group messages arrive as webhook events; see [webhooks.md](webhooks.md). `GET /api/v1/{session}/groups/{chat}/participants/v2` is described in [groups.md](groups.md).

## Group object

```json
{
  "id": "120363000000000001@g.us",
  "subject": "Team",
  "description": "Daily",
  "membersCanAddNewMember": true,
  "membersCanSendMessages": true,
  "newMembersApprovalRequired": false,
  "participants": [
    {"id": "628000000001@c.us", "pn": null, "role": "superadmin"},
    {"id": "628000000002@c.us", "pn": null, "role": "participant"}
  ]
}
```

`role` is `participant`, `admin` or `superadmin`. `id` is a LID (`<id>@lid`) when WhatsApp hides the number; `pn` then holds the number when WhatsApp sent it.

## POST /api/v1/{session}/groups

Creates a group.

Request: `participants` holds at least one id.

```json
{"name": "Team", "participants": [{"id": "628000000002@c.us"}]}
```

Response `201`: the group object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `name` is empty, `participants` is empty, or a field is not valid. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups

Lists the groups the session is in.

Request: no body. The query fields `sortBy`, `sortOrder`, `limit`, `offset` and `exclude` are accepted and ignored.

Response `200`: an object keyed by group id, each value a group object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/count

Counts the groups the session is in.

Request: no body.

Response `200`: `{"count": 1}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## POST /api/v1/{session}/groups/refresh

Reads the groups from WhatsApp again.

Request: no body.

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | The session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## POST /api/v1/{session}/groups/join

Joins a group by invite code.

Request: `code` is the part of the invite link after `https://chat.whatsapp.com/`.

```json
{"code": "AbCdEf123456"}
```

Response `200`: `{"id": "120363000000000001@g.us"}`. A group that needs approval answers the same; the session joins once an admin approves.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `code` is missing. |
| `502` | WhatsApp refused the code. |

## GET /api/v1/{session}/groups/join-info

Reads a group from its invite code without joining.

Request: the query field `code` is required.

Response `200`: the group object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `code` is missing. |
| `502` | WhatsApp refused the code. |

## GET /api/v1/{session}/groups/{chat}

Reads one group.

Request: no body.

Response `200`: the group object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` does not end in `@g.us`, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## POST /api/v1/{session}/groups/{chat}/leave and DELETE /api/v1/{session}/groups/{chat}

Leaves the group. WhatsApp has no delete: `DELETE` leaves too, and a group with members stays for them.

Request: no body.

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` does not end in `@g.us`, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## PUT /api/v1/{session}/groups/{chat}/subject

Renames the group.

Request:

```json
{"subject": "Ops"}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `subject` is empty or longer than WhatsApp allows, or `chat` is not a group id. |
| `502` | WhatsApp refused the change, for example when only admins may change the group and the session is not one. |

## PUT /api/v1/{session}/groups/{chat}/description

Sets the description. An empty `description` clears it.

Request:

```json
{"description": "Daily notes"}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `description` is longer than WhatsApp allows, or `chat` is not a group id. |
| `502` | WhatsApp refused the change. |

## GET /api/v1/{session}/groups/{chat}/invite-code

Reads the invite link.

Request: no body.

Response `200`: the link as a JSON string, for example `"https://chat.whatsapp.com/AbCdEf123456"`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, for example when the session is not an admin. |

## POST /api/v1/{session}/groups/{chat}/invite-code/revoke

Makes a new invite link and stops the old one working.

Request: no body.

Response `200`: the new link as a JSON string.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/participants

Lists the members.

Request: no body.

Response `200`: an array of the `participants` objects of the group object.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## POST /api/v1/{session}/groups/{chat}/participants/add, /api/v1/{session}/groups/{chat}/participants/remove, /api/v1/{session}/groups/{chat}/admin/promote and /api/v1/{session}/groups/{chat}/admin/demote

Adds or removes members, or makes them admins or members again.

Request: `participants` holds at least one id.

```json
{"participants": [{"id": "628000000002@c.us"}]}
```

Response `200`: one entry per member, with `requesterId`, `success` and `error`. `success` is false and `error` holds WhatsApp's reason for a member the change did not reach.

```json
[{"requesterId": "628000000002@c.us", "success": true, "error": null}]
```

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `participants` is empty, an id is not valid, or `chat` is not a group id. |
| `502` | WhatsApp refused the request, for example when the session is not an admin. |

## GET /api/v1/{session}/groups/{chat}/participants/join-requests

Lists the people waiting for approval.

Request: no body.

Response `200`: an array of `{"requesterId": "628000000003@c.us", "requesterPn": null}`.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request. |

## POST /api/v1/{session}/groups/{chat}/participants/join-requests/approve and /api/v1/{session}/groups/{chat}/participants/join-requests/reject

Approves or rejects waiting requests.

Request: `participants` holds at least one id.

```json
{"participants": [{"id": "628000000003@c.us"}]}
```

Response `200`: the same array as for adding members.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `participants` is empty, an id is not valid, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/settings/security/info-admin-only and PUT /api/v1/{session}/groups/{chat}/settings/security/info-admin-only

Reads or sets whether only admins may change the subject, description and picture.

Request: `GET` has no body. `PUT` takes `{"adminsOnly": true}`.

Response `200`: `GET` answers `{"adminsOnly": true}`. `PUT` answers the new value as a JSON boolean.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `adminsOnly` is missing, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/settings/security/messages-admin-only and PUT /api/v1/{session}/groups/{chat}/settings/security/messages-admin-only

Reads or sets whether only admins may send messages.

Request: `GET` has no body. `PUT` takes `{"adminsOnly": true}`.

Response `200`: `GET` answers `{"adminsOnly": false}`. `PUT` answers the new value as a JSON boolean.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `adminsOnly` is missing, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/settings/security/member-add-mode and PUT /api/v1/{session}/groups/{chat}/settings/security/member-add-mode

Reads or sets whether any member may add new members.

Request: `GET` has no body. `PUT` takes `{"membersCanAddNewMember": true}`.

Response `200`: `GET` answers `{"membersCanAddNewMember": true}`. `PUT` answers the new value as a JSON boolean.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `membersCanAddNewMember` is missing, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/settings/security/membership-approval and PUT /api/v1/{session}/groups/{chat}/settings/security/membership-approval

Reads or sets whether an admin must approve new members.

Request: `GET` has no body. `PUT` takes `{"newMembersApprovalRequired": true}`.

Response `200`: `GET` answers `{"newMembersApprovalRequired": false}`. `PUT` answers the new value as a JSON boolean.

| Status | When |
| --- | --- |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `newMembersApprovalRequired` is missing, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |

## GET /api/v1/{session}/groups/{chat}/picture

Reads the URL of the group's picture.

Request: no body. The query field `refresh` is accepted and ignored.

Response `200`: `{"url": "https://..."}`. `url` is `null` when the group has no picture.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the group. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the request, or the connection failed. |

## PUT /api/v1/{session}/groups/{chat}/picture

Sets the group's picture.

Request: `file.data` is a JPEG as base64, 1 byte to 5 MiB. `file.url` is refused: the worker never fetches an address it is given.

```json
{"file": {"mimetype": "image/jpeg", "data": "/9j/4AAQSkZJRg..."}}
```

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the group. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `file.data` is missing, not base64, empty or over 5 MiB, `file.url` is given, `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the picture, for example when the session is not an admin. |

## DELETE /api/v1/{session}/groups/{chat}/picture

Removes the group's picture.

Request: no body.

Response `200`: `{"success": true}`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the group. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change. |

## PUT /api/v1/{session}/groups/{chat}/participants/v2/tags/my

Sets the account's own member tag in the group. An empty `tag` clears it. No route reads the tags of other members.

Request:

```json
{"tag": "Kasir"}
```

Response `200`: `true`.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the group. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `tag` is missing, `chat` is not a group id, or the session is not `WORKING` after the wait. |
| `502` | WhatsApp refused the change. |

## GET /api/v1/{session}/groups/{chat}/settings/security/member-share-history-mode and PUT /api/v1/{session}/groups/{chat}/settings/security/member-share-history-mode

Reads or sets whether any member may share the message history with new members.

Request: `GET` has no body. `PUT` takes `{"membersCanShareHistory": true}`.

Response `200`: `GET` answers `{"membersCanShareHistory": false}`. `PUT` answers the new value as a JSON boolean.

| Status | When |
| --- | --- |
| `403` | A scoped key does not hold the group. |
| `404` | The session does not exist or is `STOPPED`. |
| `422` | `membersCanShareHistory` is missing, or `chat` is not a group id. |
| `502` | WhatsApp refused the request. |
