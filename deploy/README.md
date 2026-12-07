# deploy

Deployment files for `stroma-daemon`.

- `stroma.example.toml`: daemon configuration, every key documented. Copy it, never commit real secrets
  (`*.local.toml` is ignored). The file is parsed by the daemon's unit tests, so it stays valid.
- `registration.example.yaml`: application-service registration to add to the homeserver. Write the real one with
  `stroma register --server-name <name> --url <where the homeserver reaches the daemon>` (tokens from
  `STROMA_AS_TOKEN` / `STROMA_HS_TOKEN` or `--as-token-file` / `--hs-token-file`; `--output` writes it mode 600).
- `Dockerfile`: image with `stroma-daemon` (entry point) and `stroma`; multi-stage, the release build happens in
  the builder stage (`docker build -f deploy/Dockerfile .` from the repository root).

Run: `stroma-daemon --config stroma.toml` (or `STROMA_CONFIG=stroma.toml`); `--check-config` validates and exits.
Liveness: `GET /healthz`. Readiness (Postgres answers): `GET /readyz`.
Application-service transactions: `PUT /_matrix/app/v1/transactions/{txnId}`, acknowledged once recorded in Postgres
(tables `appservice_txn`, `appservice_event`, created at startup), idempotent by transaction and event ID.

Nothing here assumes the homeserver runs on the same machine: `homeserver_url` and `server_name`
are both required and independent (delegated setups work).

The test bench (`bench/`) shows a complete installation with compose.
