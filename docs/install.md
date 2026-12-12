# Installing Stroma

Stroma runs **next to** a Matrix homeserver you already have, as an application service: no fork, no patch, no module
of the homeserver. Installing it is **one gesture of the administrator**, `stroma init`; everything after that is done by
the organisation's owners, in Element, as actions: Stroma asks them to set the organisation up.

[Tutorial 1](tutorials/01-install.md) follows this page on a throwaway homeserver, with the exact commands.

> Version 0.1.0, early development: read [security and its limits](security.md) first. The image is
> `ghcr.io/organyzm/stroma:0.1.0`; the TypeScript SDK is on npm, [`@matrix-stroma/sdk`](../sdk).

## What you need

| | |
|---|---|
| A homeserver | Synapse 1.164 or later (tested). Room version 12 is required. The Conduit family (Conduit, conduwuit, continuwuity, tuwunel): see below. Dendrite: not supported. |
| Docker with Compose v2 | the image `ghcr.io/organyzm/stroma` (linux/amd64); or build it from `deploy/Dockerfile` (BuildKit, 10 to 30 minutes, 4 GB of disk) |
| A public HTTPS host for `/_stroma/` | for browsers (widgets, the verification page), MCP clients and capabilities; a local trial works on loopback |
| The owners | the Matrix IDs of the people who will own the organisation (one is enough), each with Element (Web or X) |

## 1. One gesture: `stroma init`

In an empty directory of the server (`/opt/stroma` below), as root (it writes Synapse's configuration):

```bash
mkdir -p /opt/stroma && cd /opt/stroma
docker run --rm --network host --user 0 -v /opt/stroma:/work -w /work \
  -v /etc/synapse:/etc/synapse --entrypoint stroma ghcr.io/organyzm/stroma:0.1.0 \
  init --homeserver https://matrix.acme.example \
       --owner @lea:acme.example --owner @tom:acme.example \
       --public-url https://stroma.acme.example \
       --synapse /etc/synapse/homeserver.yaml
```

(With the `stroma` binary installed on the host, it is `stroma init …` with the same options.)

| Option | |
|---|---|
| `--homeserver` | where the homeserver's client API answers |
| `--owner` | an owner of the organisation (repeat it); nobody else is asked anything |
| `--public-url` | where browsers reach Stroma (your reverse proxy, step 3) |
| `--synapse <homeserver.yaml>` | Synapse: adds the registration to its `app_service_config_files`; a copy of `homeserver.yaml` is kept first (`homeserver.yaml.stroma-backup-<time>`). `--synapse-path` says where Synapse sees the file when it runs in a container (`/data/stroma-registration.yaml`) |
| `--homeserver-internal` | where the daemon reaches the homeserver, when it is not `--homeserver` (`http://synapse:8008` on a Docker network) |
| `--network` | the Docker network of the homeserver: the daemon joins it, and the homeserver reaches it at `http://stroma:8009` |
| `--server-name` | the domain of your Matrix IDs, when it is not the first owner's |
| `--dir`, `--image`, `--daemon-url`, `--no-compose` | where to write; the image; where the homeserver reaches the daemon; no compose file (a binary installation) |

It writes:

- `secrets/`: every secret of the instance, generated (the tokens between the homeserver and Stroma, Postgres's
  password, the key that seals the capabilities' accounts, the verification page's code), readable by the daemon only;
- `stroma-registration.yaml`: the registration the homeserver loads (Stroma's exclusive namespace `@stroma`,
  `@stroma_*`; no room, no alias);
- `stroma.toml`: the configuration, with the owners (`[setup] owners`) and Stroma's device (`[requests]`) on;
- `compose.yaml`: Postgres and the daemon.

**The Conduit family** has no configuration file for application services: `stroma init` detects it and prints the
message to send in the admin room (`!admin appservices register` followed by the registration in a code block; on
Conduit itself `@conduit:<server>: register-appservice`). That message is the administrator's gesture there. Not tested
yet.

**Another homeserver**: load `stroma-registration.yaml` the way it loads application services.

`stroma init` never touches an instance already configured: when `stroma.toml` exists, it stops (`--force` writes
everything again, with new secrets).

## 2. Start it

```bash
systemctl restart synapse        # or: docker restart synapse (it loads the registration)
docker compose up -d
until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done   # ready: Postgres answers, migrations ran
```

## 3. Reverse proxy

On the public HTTPS host (`--public-url`), route to the daemon (port 8009):

- `/_stroma/` (the API, the widgets, MCP, the verification page, the one-time pages of secrets);
- `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server` and
  `/.well-known/openid-configuration/_stroma` (MCP clients read their OAuth metadata there, [mcp.md](mcp.md)).

Keep `/_matrix/app/` on the private network: only the homeserver calls it. The test bench shows a complete
installation behind Traefik ([`bench/compose.yaml`](../bench/compose.yaml)).

## 4. The setup, in Element

The administrator is done. At its first start, Stroma does the rest with the owners, through actions:

1. Each owner gets two encrypted rooms with Stroma: their **command center** (where they launch actions) and
   **Impulse** (approvals and news), once they have signed in with Element (or any client with encryption): a message
   encrypted before a person's first device exists could never be read by it, so Stroma waits for it.
2. Stroma asks each owner to **verify** it: a verification request appears in Element (accept it, or open the member
   Stroma → Verify); the emojis to compare are also on Stroma's verification page (`/_stroma/verify`, code in
   `secrets/verify_code`).
3. In Impulse, a message opens the **questionnaire**, in its thread: what the organisation will be able to do (the
   actions, by category; nothing to install), then its **name**, then the **kinds** of its spaces (a poll: "Simple:
   Space › Space or Item › Item", or "Organisation › Team, Folder or Project › Deliverable › Task").
4. The last answer proposes the **setup**: every owner receives in Impulse the summary and a poll **Approve / Reject**.
   **One owner is enough**, from a device Stroma verified; the others then read "Approved by …".
5. The setup is an action (`instance.setup`) that plays other actions, each one in the journal: it loads the kinds
   (`kinds.set`), starts Stroma's daily work (the default flows, `flow.enable`), creates the organisation
   (`space.create`), makes the other owners its owners (`role.grant`) and closes the setup (`instance.done`).

Rejected or expired, the setup can be asked again: `!setup` in a command center. See [actions](actions.md#the-instance-its-setup-and-its-settings)
and [approval](approval.md).

**Element X**: the questionnaire is a thread and polls, which Element X shows; the bench tests it with Element Web
(captures) and a scripted client. Verifying Stroma from Element X, and answering polls in a thread there, remain to
be checked by hand.

## What stays outside actions

Everything an organisation does is an action. A few things are not, on purpose:

| | Why | How |
|---|---|---|
| Bootstrap | before Stroma runs, nobody can launch an action | `stroma init`, the homeserver loading the registration |
| The instance's secrets | they are the root of trust | files in `secrets/`, never in a message (a secret an action needs comes by a one-time link) |
| The owners named at installation | the administrator decides who owns | `[setup] owners` in `stroma.toml` (then a restart) |
| Rescue | when Stroma is down, or the organisation has lost all its owners | [operations](operations.md): `stroma rebuild`, backup and restore, updates; an organisation without owner gets one back by an admin command |
| Signing in and verifying devices | Matrix's job | Element; Stroma checks every request from a verified device |
| Native Matrix gestures | chatting, leaving a room, the homeserver's admin | Matrix; Stroma watches the rooms it made and corrects them (the reconciliation flow) |
| The cache of rights | an optimisation | Stroma keeps it in step by itself |

## An instance already configured

An instance that ran before `[setup]` existed has no owners named at installation: no setup is asked, nothing changes
(Organyzm's production, for one). If `[setup] owners` is added to an instance whose graph already has spaces, the setup
is **skipped** (logged: `installation setup=skipped`); the owners named there still decide the instance's own settings
(`model.set`, `flow.create`…). Updating Stroma never runs the setup again.

## Manual installation (without `stroma init`)

`stroma init` only writes files; you may write them yourself: the registration with `stroma register --server-name
<name> --url <daemon url>` (tokens from `STROMA_AS_TOKEN` / `STROMA_HS_TOKEN`), the configuration from
[`deploy/stroma.example.toml`](../deploy/stroma.example.toml) (every key documented; `stroma-daemon --config
stroma.toml --check-config` checks it), the compose file from [`deploy/compose.example.yaml`](../deploy/compose.example.yaml).

- **OpenID**: people sign in to the API with an OpenID token their **own** homeserver checks. The daemon finds a server
  as federation does (`.well-known/matrix/server`, else port 8448); `[openid.servers]` gives it an address serving
  `/_matrix/federation/v1/openid/userinfo` when that does not work (a private homeserver, federation off).
- **OpenFGA** is optional (`[openfga]`): without it, permissions are evaluated on Postgres.
- Synapse creates Stroma's account (`@stroma`) by itself; on a homeserver that does not, create it once with the
  `as_token` (`"inhibit_login": true`, MSC4190).

## Optional parts

### Stroma's device (MSC4190)

`stroma init` turns `[requests]` on: Stroma has **one** device, `@stroma_device`, in the command centers and Impulse rooms
only (`@stroma` itself never has a device: it never receives the keys of your discussions). An application service
cannot log in through MAS, so the daemon creates that device itself with **MSC4190**: the registration carries
`io.element.msc4190: true` (recent Synapse reads it). A homeserver without MSC4190 cannot host Stroma's device: without
it there is no command center, no setup in Element, and the device-only actions (`approval.decide`, `delegation.grant`,
`member.vouch`) are denied. Its crypto store lives in `state/` (back it up, [operations](operations.md)).

### Matrix Authentication Service (MAS)

With MAS, people sign in to Element through MAS; nothing changes for Stroma, which checks their OpenID tokens with the
homeserver. For MCP clients signing in with a browser, make Stroma a static client of MAS (`[mcp.mas]`,
[mcp.md](mcp.md)).

### Approvals

`[approval]` sets the delays and `identity`: by default a decision comes from a device Stroma **verified**;
`identity = "tofu"` accepts the identity pinned on the person's first encrypted request. See [approval](approval.md).

### Invitations by e-mail

`member.invite` sends a one-time link through a capability action of yours (an e-mail capability), as the person who
invites; without `[invitations]` it is refused:

```toml
[invitations]
send = "mail.send"                                   # the capability action that sends the e-mail
link = "https://app.acme.example/invite/{token}"     # your application's page; it calls member.accept
ttl_days = 14
```

### Capabilities

Each capability is an HTTP service of yours with a manifest. `stroma install <capability.toml> --url <service url>`
checks the manifest and prints the `[[capabilities.services]]` entry to add; restart the daemon
([capabilities](capabilities.md), [tutorial 4](tutorials/04-capability-typescript.md)).

## Encryption and federation

Designed for, not tested yet: kinds can ask for encrypted rooms (`encrypted: true`; the structure stays in state events,
which are never encrypted); owners and people of other servers are named by their full IDs and their OpenID tokens are
checked against their own server. See [security](security.md).
