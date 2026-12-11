# Installing Stroma

Stroma runs **next to** a Matrix homeserver you already have, as an application service: no fork, no patch, no module
of the homeserver. You add three things: Postgres, the daemon `stroma-daemon`, and one registration file the
homeserver loads. This page installs them with Docker Compose; [tutorial 1](tutorials/01-install.md) follows it step by
step on a throwaway homeserver, with the exact commands.

> Version 0.1.0, early development: read [security and its limits](security.md) first. The image is
> `ghcr.io/organyzm/stroma:0.1.0`; the TypeScript SDK is on npm, [`@matrix-stroma/sdk`](../sdk).

## What you need

| | |
|---|---|
| A homeserver | Synapse 1.164 or later (tested). Room version 12 is required. Conduit forks and Dendrite: below. |
| Docker with Compose v2 | the image `ghcr.io/organyzm/stroma` (linux/amd64); building it yourself from `deploy/Dockerfile` needs BuildKit, 10 to 30 minutes and 4 GB of disk |
| Postgres 14 or later | the source of truth; the compose file below runs one |
| A public HTTPS host for `/_stroma/` | only for browsers (widgets), MCP clients and capabilities' call-backs; a local trial works on loopback |

Choose two names first:

- **`server_name`**: the domain in your Matrix IDs (`@lea:acme.example` → `acme.example`).
- **`homeserver_url`**: where the daemon reaches the homeserver's client API (`https://matrix.acme.example`, or a
  private address such as `http://synapse:8008`). The two are independent: delegated setups work.

## 1. The image and the example files

```bash
docker pull ghcr.io/organyzm/stroma:0.1.0
git clone --branch v0.1.0 https://github.com/organyzm/stroma.git   # deploy/compose.example.yaml, deploy/stroma.example.toml
```

Or build the image from the source: `docker build -f deploy/Dockerfile -t stroma-daemon .` in the clone (then use
`image: stroma-daemon` in the compose file).

The image holds `stroma-daemon` (the entry point) and `stroma` (the command line), and runs as uid 10001.

## 2. Secrets

In a directory of your deployment (`/opt/stroma` below), never in a repository:

```bash
mkdir -p /opt/stroma/secrets && cd /opt/stroma
openssl rand -hex 32 > secrets/as_token          # Stroma's token towards the homeserver: keep it like a private key
openssl rand -hex 32 > secrets/hs_token          # the homeserver's token towards Stroma
openssl rand -hex 24 > secrets/postgres_password
echo "postgres://stroma:$(sudo cat secrets/postgres_password)@postgres:5432/stroma" > secrets/database_url
openssl rand -hex 32 > secrets/capabilities_key  # seals the capabilities' accounts (64 hex characters)
chmod 600 secrets/* && sudo chown 10001 secrets/*  # the daemon's user reads them
```

The `as_token` is the root of every structure Stroma created (it acts as their creator).

## 3. Register the application service

`stroma register` writes the registration file; the homeserver reaches the daemon at `--url`:

```bash
docker run --rm --entrypoint stroma \
  -e STROMA_AS_TOKEN="$(sudo cat secrets/as_token)" -e STROMA_HS_TOKEN="$(sudo cat secrets/hs_token)" \
  stroma-daemon register --server-name acme.example --url http://stroma:8009 > stroma-registration.yaml
```

Its namespace is `@stroma` and `@stroma_*` on your server, exclusive; no room or alias namespace (Stroma sees only the
rooms it is invited to). It carries `io.element.msc4190: true` (Stroma's device, [requests](requests.md)).
Example: [`deploy/registration.example.yaml`](../deploy/registration.example.yaml).

**Synapse** (`homeserver.yaml`), then restart Synapse:

```yaml
app_service_config_files: [/data/stroma-registration.yaml]
listeners:
  - port: 8008
    resources:
      - names: [client, federation]   # or [client, openid]: the userinfo endpoint Stroma checks OpenID tokens with
```

Synapse sends one transaction at a time and retries it until acknowledged; Stroma acknowledges only once it is recorded
in Postgres, so nothing is lost while the daemon is down.

**Conduit family** (Conduit, conduwuit, continuwuity): register in the admin room (`register-appservice` in Conduit,
`!admin appservices register` in the forks) with the YAML in a code block. Room version 12 is needed (recent releases
of the forks); the OpenID userinfo endpoint comes with the federation API. Not tested yet.

**Dendrite** does not support room version 12 at the time of writing: not supported.

## 4. Configure the daemon

Start from [`deploy/stroma.example.toml`](../deploy/stroma.example.toml) (every key documented). A minimal
`stroma.toml`:

```toml
[http]
bind = "0.0.0.0:8009"

[matrix]
homeserver_url = "http://synapse:8008"     # where the daemon reaches the homeserver
server_name = "acme.example"               # the domain in Matrix IDs
as_token_file = "/config/secrets/as_token"
hs_token_file = "/config/secrets/hs_token"

[database]
url_file = "/config/secrets/database_url"

[api]
public_url = "https://stroma.acme.example" # where browsers, MCP clients and capabilities reach /_stroma/

[openid.servers]                           # only when the daemon can't find your homeserver as federation does
"acme.example" = "http://synapse:8008"

[graph]
kinds = "organyzm"                         # organization, team, folder, project, deliverable, task (kinds/README.md)

[authz]
model = "stroma/default"                   # or the path of your model (authz.md)
```

- **OpenID**: people sign in to the API with an OpenID token their **own** homeserver checks. The daemon finds a server
  as federation does (`.well-known/matrix/server`, else port 8448); `[openid.servers]` gives it an address
  serving `/_matrix/federation/v1/openid/userinfo` when that does not work (a private homeserver, federation off).
- **OpenFGA** is optional (`[openfga]`): without it, permissions are evaluated on Postgres.
- **Requests from devices** (`[requests]`, off by default): Stroma's own device in each person's encrypted command
  room, needed for approvals, delegations to agents and every action the model keeps for devices. See below.
- **Received actions** (`action.create`, [actions.md](actions.md)): their widgets are served only from `[widgets] origin`
  (another host than `api.public_url`, pointed at the daemon); without it, they are not served.
- `stroma-daemon --config stroma.toml --check-config` validates the file and exits.

## 5. Run it

[`deploy/compose.example.yaml`](../deploy/compose.example.yaml) runs Postgres and the daemon. Put the homeserver on the same
network (or set `homeserver_url` to its address) and copy the file next to `stroma.toml` and `secrets/`:

```bash
docker compose up -d
until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done   # ready: Postgres answers, migrations ran
curl -fsS http://127.0.0.1:8009/healthz        # live
curl -fsS http://127.0.0.1:8009/_stroma/v1/version
```

Migrations run at start-up. Synapse creates Stroma's account (`@stroma`, the registration's `sender_localpart`) by
itself; check it with `curl -H "Authorization: Bearer <as_token>" <homeserver>/_matrix/client/v3/account/whoami`. On a
homeserver that does not (an error other than `M_USER_IN_USE` below), create it once with the `as_token` (with
`"inhibit_login": true` when the registration carries MSC4190, as `stroma register` writes it):

```bash
curl -fsS -X POST -H "Authorization: Bearer $(sudo cat secrets/as_token)" \
  -d '{"type":"m.login.application_service","username":"stroma","inhibit_login":true}' \
  http://127.0.0.1:8008/_matrix/client/v3/register
```

In Element, open a direct message with `@stroma:acme.example`: Stroma answers with the link to your **command center**
(an encrypted room with its device; it is also opened for each person who gets a role). Verify Stroma there, then send
`!help`.

## 6. Reverse proxy

On a public HTTPS host (`stroma.acme.example`), route to the daemon (port 8009):

- `/_stroma/` (the API, the Tree widget, MCP, the verification page);
- `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server` and
  `/.well-known/openid-configuration/_stroma` (MCP clients read their OAuth metadata there, [mcp.md](mcp.md)).

Keep `/_matrix/app/` on the private network: only the homeserver calls it. The test bench shows a complete
installation behind Traefik ([`bench/compose.yaml`](../bench/compose.yaml)).

## 7. Optional parts

### Requests from devices and Stroma's device (MSC4190)

`[requests] enabled = true` gives Stroma **one** device, `@stroma_device`, in the command centers only
(`@stroma` itself never has a device: it never receives the keys of your discussions). An application service cannot log in
through MAS, so the daemon creates that device itself with **MSC4190**: the registration carries
`io.element.msc4190: true` (recent Synapse reads it; nothing to enable in `homeserver.yaml`). A homeserver without MSC4190
(or without the `device_id` assertion of MSC3202) cannot host Stroma's device: leave `[requests]` off there.

```toml
[requests]
enabled = true
identity = "verified"                               # or "tofu"
store_path = "/var/lib/stroma/requests"            # a persistent volume, backed up (operations.md)
verify_code_file = "/config/secrets/verify_code"   # the verification page's code, 12 characters or more
```

Mount a volume at `/var/lib/stroma` in the daemon's service (`- stroma-requests:/var/lib/stroma`, and `stroma-requests:`
under `volumes:`): the image makes that directory the daemon's (uid 10001), so a new volume starts writable. The log
says `Stroma's device is running user=@stroma_device:…` once the device exists.

Without `[requests]`, the actions the model keeps for devices (`approval.decide`, `delegation.grant`, `member.vouch`)
are **denied**; with it, the same actions asked through the API are held until the person confirms from their device.

See [requests](requests.md) and [security](security.md).

### Matrix Authentication Service (MAS)

With MAS, people sign in to Element through MAS; nothing changes for Stroma, which checks their OpenID tokens with the
homeserver. For MCP clients signing in with a browser, make Stroma a static client of MAS (`[mcp.mas]`,
[mcp.md](mcp.md)).

### Approvals

`[approval]` sets the flows, their delays and `identity`: by default a decision comes from a device Stroma
**verified**; `identity = "tofu"` accepts the identity pinned on the person's first encrypted request, for deployments
without an operator to verify every person (a vouch still needs a verified identity). See [approval](approval.md).

### Invitations by e-mail

`member.invite` sends a one-time link through a capability action of yours (an e-mail capability), as the person who
invites; without `[invitations]` it is refused:

```toml
[invitations]
send = "mail.send"                                   # the capability action that sends the e-mail
link = "https://app.acme.example/invite/{token}"     # your application's page; it calls member.accept
ttl_days = 14
```

The capability must be enabled where people invite ([authorization](authz.md#the-model)).

### Capabilities

Each capability is an HTTP service of yours with a manifest. `stroma install <capability.toml> --url <service url>`
checks the manifest and prints the `[[capabilities.services]]` entry to add; restart the daemon
([capabilities](capabilities.md), [tutorial 4](tutorials/04-capability-typescript.md)).

## Encryption and federation

Designed for, not tested yet: kinds can ask for encrypted rooms (`encrypted: true`; the structure stays in state events,
which are never encrypted); people of other servers are named by their full IDs and their OpenID tokens are checked
against their own server. See [security](security.md).
