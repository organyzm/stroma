# deploy

Deployment files for `stroma-daemon`, and how to install it next to a homeserver.

- `stroma.example.toml`: daemon configuration, every key documented. Copy it, never commit real secrets
  (`*.local.toml` is ignored). The file is parsed by the daemon's unit tests, so it stays valid.
- `registration.example.yaml`: application-service registration to add to the homeserver. Write the real one with
  `stroma register --server-name <name> --url <where the homeserver reaches the daemon>` (tokens from
  `STROMA_AS_TOKEN` / `STROMA_HS_TOKEN` or `--as-token-file` / `--hs-token-file`; `--output` writes it mode 600).
- `Dockerfile`: image with `stroma-daemon` (entry point) and `stroma`; multi-stage, the release build happens in
  the builder stage (`docker build -f deploy/Dockerfile .` from the repository root).
- `compose.example.yaml`: Postgres and the daemon, to add next to an existing homeserver.

Run: `stroma-daemon --config stroma.toml` (or `STROMA_CONFIG=stroma.toml`); `--check-config` validates and exits.
Liveness: `GET /healthz`. Readiness (Postgres answers): `GET /readyz`. Migrations run at start-up.

Nothing here assumes the homeserver runs on the same machine: `homeserver_url` and `server_name`
are both required and independent (delegated setups work). The test bench (`bench/`) shows a complete
installation with compose, behind Traefik.

## Installing

1. **Postgres** (14 or later): a database and a user for Stroma; `database.url` (or `STROMA_DATABASE_URL`).
2. **Tokens**: two random secrets, `as_token` and `hs_token` (`openssl rand -hex 32`). The `as_token` is the
   root of every structure Stroma created (it acts as their creator): keep it like a private key.
3. **Registration**: `stroma register --server-name example.org --url http://stroma:8009 --output stroma.yaml`,
   then give the file to the homeserver (below). Namespace: `@stroma` and `@stroma_*`, exclusive; no room or
   alias namespace (Stroma sees only the rooms it is invited to).
4. **Daemon**: `stroma.toml` from the example: `[matrix]` (homeserver URL, server name, tokens), `[database]`,
   `[api] public_url` (where browsers reach `/_stroma/`: the Tree widget and the API), `[graph] kinds`.
5. **Reverse proxy**: route `/_stroma/` on a public host to the daemon (port 8009), and on the same host
   `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server` (MCP clients read their OAuth
   metadata there, `docs/mcp.md`). Keep `/_matrix/app/` on the private network: only the homeserver calls it.
6. **OpenID**: people sign in to the API with an OpenID token their homeserver checks. The daemon reaches each
   server like federation does (`.well-known/matrix/server`, else port 8448). If your own homeserver is not
   reachable that way from the daemon, add it to `[openid.servers]` with an internal URL serving
   `/_matrix/federation/v1/openid/userinfo`.
7. Create the `@stroma` account once (the registration API with the `as_token`):
   `curl -X POST -H "Authorization: Bearer $AS_TOKEN" -d '{"type":"m.login.application_service","username":"stroma"}' https://matrix.example.org/_matrix/client/v3/register`.
8. In Element, open a direct message with `@stroma:example.org` and send `!help`.

### Synapse

```yaml
app_service_config_files: [/data/stroma.yaml]
default_room_version: "12"     # rooms created by @stroma are v12 anyway
listeners:
  - port: 8008
    resources:
      - names: [client, openid]  # openid: the userinfo endpoint Stroma checks tokens with (federation may stay off)
```

Synapse sends one transaction at a time and retries it until it is acknowledged; Stroma acknowledges only once a
transaction is recorded in Postgres, so nothing is lost while the daemon is down.

### Conduit family (Conduit, conduwuit, continuwuity)

Application services are registered by a command in the admin room (`register-appservice` in Conduit,
`!admin appservices register` in conduwuit and continuwuity), followed by the YAML file in a code block. Room version 12 must be supported (recent releases of the forks); the OpenID
userinfo endpoint is served with the federation API (enable federation, or expose that one path to the daemon).
Not tested yet.

### Dendrite

```yaml
app_service_api:
  config_files: [/etc/dendrite/stroma.yaml]
```

Dendrite does not support room version 12 at the time of writing: Stroma needs it (`@stroma` as creator holds
power no one can remove). Not supported until it does.

### Matrix Authentication Service (MAS) and MSC4190

With MAS (OIDC sign-in), people sign in to Element through MAS; nothing changes for Stroma, which checks their
OpenID tokens with the homeserver. `@stroma` has **no device** (it never receives room keys, D4) and acts with its
`as_token` only.

Requests from devices (`[requests]`, stroma-requests) need **one** device: `@stroma_device`, an account of the
exclusive namespace, in the encrypted command rooms only. An application service cannot log in through MAS, so the
daemon creates that device itself with **MSC4190**: the registration written by `stroma register` carries
`io.element.msc4190: true` (recent Synapse reads it, the bench runs 1.164; nothing to enable in `homeserver.yaml`), the daemon
registers `@stroma_device` (`inhibit_login`), creates its device (`PUT /devices/{id}`) and then sends every
request of the device with the `as_token` and `?user_id=…&device_id=…`. Without MAS the same works. A homeserver
without MSC4190 (or without the `device_id` assertion of MSC3202) cannot host Stroma's device: leave `[requests]`
off there. The crypto store lives in `[requests] store_path`: a persistent volume, backed up.

## Encryption and federation

Designed for, not tested yet: kinds can ask for encrypted rooms (`encrypted: true`, structure stays in state events,
which are never encrypted); people of other servers are named by their full IDs and their OpenID tokens are
checked against their own server. The bench runs one server, unencrypted rooms.
