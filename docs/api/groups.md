# Groups

Read the members of a group. Every route needs `X-Api-Key`; see [keys.md](keys.md#errors-on-any-route) for the errors every route can return.

FastWA sends text and images to a group through the ordinary send routes with a `chatId` such as `120363000000000001@g.us`, and it sends the text messages of a group as `message` webhook events; see [sending.md](sending.md), [media.md](media.md) and [webhooks.md](webhooks.md#group-messages). It does not create groups, join or leave them, or change members or settings, and it sends no other group event.

## GET /api/{session}/groups/{chat}/participants/v2

Lists the current members of a group, as WAHA's `participants/v2` does. `{chat}` is the group id with its server, `120363000000000001@g.us`; write `@` as `%40` in a URL.

Request: no body. The session must be `WORKING`, and the account must be a member of the group.

Response `200`:

```json
[
  {"id": "202323578073217@lid", "pn": "628000000001@c.us", "role": "superadmin"},
  {"id": "111222333@lid", "pn": null, "role": "participant"},
  {"id": "628000000003@c.us", "pn": "628000000003@c.us", "role": "admin"}
]
```

`id` is the member's id in the form the group uses, `<id>@lid` or `<digits>@c.us`. `pn` is the member's number as `<digits>@c.us`, or `null` when the session does not know it. `role` is `participant`, `admin` or `superadmin`. The list holds only current members, so a member who left is absent. Each call asks WhatsApp.

A scoped key needs `contacts:read` and the group id (without `@g.us`) in its `recipients`, or `*`.

| Status | When |
| --- | --- |
| `422` | `{chat}` is not a group id ending in `@g.us`, or the session does not exist or is not `WORKING`. |
| `502` | WhatsApp refused the query, for example because the account is not in the group, or the session has no connection. |
