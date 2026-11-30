# Security policy

FastWA holds the keys of linked WhatsApp sessions, API keys and webhook secrets, so we take security
reports seriously.

## Reporting a vulnerability

Please **do not open a public issue.** Report it privately through
[GitHub's private vulnerability reporting](https://github.com/Biwara-Solution/FastWA/security/advisories/new),
or by email to **contact@biwarasolution.com** with "FastWA security" in the subject.

Include what you found, how to reproduce it, and what an attacker could do with it. We will
acknowledge the report within a few working days, keep you informed while we fix it, and credit you
in the release notes if you wish.

## Supported versions

The latest 1.x release is supported. Fixes land on `main` and ship as a new patch release; run the
newest tag.

## What is in scope

- a key, master key, QR value, pair code, webhook secret, message text, caption, phone number or chat
  id reaching a log, a metric label, an error message or a response it should not be in;
- an API key that reaches a route, a session or a recipient its scopes do not allow, or a way around
  the rate limit or the daily send cap;
- a webhook URL that passes `FASTWA_WEBHOOK_ALLOW` and still makes the worker call a host it should
  not (loopback, link-local or cloud metadata addresses included);
- the session store, the outbox or the media spool readable without the master key, or a sealed
  worker that answers as if it were unsealed;
- a crafted request, media file or WhatsApp event that makes the worker use unbounded memory, disk or
  time;
- a dependency with a known vulnerability that affects FastWA.

[docs/security.md](docs/security.md) describes what the code does to protect each of these.
