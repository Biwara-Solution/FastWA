# Open work

- `tests/support/fakes.rs`: `WebhookSink` records bodies in memory and does not serve HTTP. Task 1.16
  replaces it with an in-process HTTP server that also records headers and can answer with a chosen
  status.
