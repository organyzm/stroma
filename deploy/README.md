# deploy

Deployment files for `stroma-daemon`.

- `stroma.example.toml`: daemon configuration, every key documented. Copy it, never commit real secrets
  (`*.local.toml` is ignored). The file is parsed by the daemon's unit tests, so it stays valid.
- `registration.example.yaml`: application-service registration to add to the homeserver.

Run: `stroma-daemon --config stroma.toml` (or `STROMA_CONFIG=stroma.toml`); `--check-config` validates and exits.
Liveness: `GET /healthz`.

Nothing here assumes the homeserver runs on the same machine: `homeserver_url` and `server_name`
are both required and independent (delegated setups work).

Container images and compose files come with the test bench (`bench/`).
