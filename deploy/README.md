# deploy

Deployment files for `stroma-daemon`. **How to install Stroma next to a homeserver: [docs/install.md](../docs/install.md)**
(and [tutorial 1](../docs/tutorials/01-install.md), on a throwaway homeserver).

- `stroma.example.toml`: daemon configuration, every key documented. Copy it, never commit real secrets
  (`*.local.toml` is ignored). The file is parsed by the daemon's unit tests, so it stays valid.
- `registration.example.yaml`: the shape of the application-service registration; write the real one with
  `stroma register --server-name <name> --url <where the homeserver reaches the daemon>` (tokens from
  `STROMA_AS_TOKEN` / `STROMA_HS_TOKEN` or `--as-token-file` / `--hs-token-file`; `--output` writes it mode 600).
- `Dockerfile`: image with `stroma-daemon` (entry point) and `stroma`; multi-stage, the release build happens in
  the builder stage (`docker build -f deploy/Dockerfile .` from the repository root).
- `compose.example.yaml`: Postgres and the daemon, to add next to an existing homeserver.

Run: `stroma-daemon --config stroma.toml` (or `STROMA_CONFIG=stroma.toml`); `--check-config` validates and exits.
Liveness: `GET /healthz`. Readiness (Postgres answers): `GET /readyz`. Migrations run at start-up. Day-to-day
operations (backups, rebuild, upgrades): [docs/operations.md](../docs/operations.md).
