# Capabilities (stroma-capabilities)

A **capability** acts on the outside world through its actions (send an e-mail, open an issue, create an invoice), written by a
developer in **any language** as an HTTP service and declared by a **manifest**, `capability.toml`. Its actions join
the one catalog of Stroma: same pipeline as `space.*` (input schema, kinds, the model's Authorizer, the Gate with
approvals, the journal), same commands in Matrix, same preview, same API. Examples:
[`examples/capabilities/send-email`](../examples/capabilities/send-email) (Python, standard library only) and
[`examples/capabilities/tickets`](../examples/capabilities/tickets) (TypeScript, [`@matrix-stroma/sdk`](../sdk): `capability()`
writes the manifest, `serve()` checks signatures, runs each call ID once and hands `run` a client bound to the call's
token).

Each action of a capability joins the catalog as an action whose executor is `http` (see [actions.md](actions.md)): the
manifest below is read as before and converted, nothing else changes. An action may also say how it is launched in a
command center: `command = "send"` (`!send`; none: `!mail.send field=value` only), `aliases`, `args = ["to", "subject"]`
(positional words) and `category` (`main` by default, `expert`, `internal`). Two actions with the same word are refused
when the daemon starts. More actions may be added later on a capability this Stroma serves, as packages
(`action.create`, `executor = "http"`, `service = "mail"`). Since stroma-18 it may also give its name for people, `label = "Send an e-mail"`, and what Stroma says once it is
done, `done = "An e-mail went to {to}: {subject}."` (`{field}` told in words; a secret never): Stroma's messages and the
Actions widget use them instead of `mail send`.

## The manifest

```toml
name = "mail"                     # prefix of its actions: mail.send
summary = "Send e-mails from a shared mailbox."
account = "space"                 # none | space (set on a space, inherited below) | user (each person's own)
                                  # | user_or_space (the caller's own when she has one, else the space's)
reads = []                        # ["messages"]: reads a space's messages (refused in encrypted rooms by default)
subscribe = ["node.archived"]     # changes of the graph relayed to POST <url>/events, signed
calls = ["space.create"]          # actions it may call back through the API, for the person (bounded token)
transfer = true                   # its data of a branch travels with a transfer: POST <url>/transfer/export and
                                  # /transfer/import, signed (docs/transfer.md)

[widget]                          # optional: its screen in the rooms where it is enabled (widgets.md)
url = "widget/index.html"         # absolute, or relative to the service's public_url
name = "E-mail"

[secrets]                         # the account's fields: write-only, sent at call time, never readable back
smtp_url = "smtp://user:password@host:port"

[oauth]                           # account = "user" connected by OAuth (endpoints and client in the daemon's config)
scopes = ["repo"]

[actions.send]
summary = "Send an e-mail."
requires = "contribute"           # permission on the space the call names (the model may override it)
approval = { by = "manage" }      # optional: by = <permission> | "self", when = "always" | "agent", flow, params
kinds = ["project", "task"]       # optional: offered only in these kinds
[actions.send.input]              # short form: string, integer, number, boolean, object, array, email; "?" = optional
to = "email"                      # or a JSON Schema object (type = "object", properties, required)
subject = "string"
text = "string?"
```

**A second space** (oz-stroma-02b): an input field of type `node` (`to = "node"`: the action's `requires`;
`to = "node:manage"`: that permission; `"node?"` optional) names another space: it is resolved like `node` (aliases
too), is a **target** of the Authorizer in the role of its field name (`to`), with its permission (the model may set
another one: `memory.move: {node: contribute, to: manage}`, and `approvals.<a>.on: to`), and reaches the capability in
`targets.<field>` (`{ id, key, name, kind }`). The capability must be enabled on `node`, not on the second space.

**A private output** (`output = "private"` on an action, oz-stroma-02b): the output is given to the caller only, in the
answer of the API, the SDK or the MCP tool; the journal keeps `{"private": true}`, an answer in a room (a command, a
device's request) says `{"private": true}` too, and such a call never waits for an approval (it is denied instead of
held: nobody would be waiting for its output).

**Capabilities of a kind** (`capabilities: [mail]` in the kind set, oz-stroma-02b): enabled on a node created with that
kind or taking it (`space.set_kind`), default instance, no settings nor account (set them with `capability.enable` or
`account.set`); journaled as `capability.enable` of who created it, output `by_kind`; never over a row of the node's own
(a capability disabled there on purpose stays disabled), nothing when it already holds from above.

Every action gets two more fields: `node` (required: the space it runs in, its target in the role `node` with the
permission `requires`) and `instance` (optional, see below). `approval` becomes a rule of the approval policy, exactly
like the model's `approvals:`; when the model names the same action, **the model's rule wins** (the operator over the
developer, a-trancher D39). A manifest declaring `reads = ["messages"]` is refused by the Gate in a space whose kind is
`encrypted`, unless `[capabilities] reads_in_encrypted` names it (designed for, not tested: decision 9).

## Installation, instances, accounts

- `capability.enable { node, capability, instance?, settings?, account? }` (formerly `action.enable`, both names accepted; needs `manage`): the capability holds on
  that space and **everything below**; the nearest installation above a space decides, so `capability.disable` lower
  down turns it off there. A call outside every enabled space is **denied** by the capability Gate, before any
  approval is asked.
- **Several instances** live side by side (`instance = "support"`, default `default`): each with its settings and
  account. A call names one with `instance=`; without it, `default` if it holds there, else the only one enabled, else
  the call is refused as ambiguous.
- **Space accounts** (`account = "space"`): set with `capability.enable` or `account.set { node, capability, instance?,
  account }`, inherited below (the nearest one decides).
- **Copying an installation** (`capability.copy { node, capability, instance?, to }`, needs `manage` on both spaces): the
  instance that serves on `node` (installed there or above) is installed on `to` with the same settings, and its space
  account, opened by Stroma and **sealed again** for `to` (bound to that row), never passing through the client nor
  the journal; the output gives field names only.
- **User accounts** (`account = "user"`): each person's own. With `[oauth]`, `POST /_stroma/v1/accounts/{capability}/connect`
  answers the provider's `authorize_url`; the provider sends the person back to `/_stroma/v0/accounts/callback`, where
  Stroma exchanges the code and stores the answer as the person's account (`account.connect`, through the write path).
  A manifest with `[oauth]` may be loaded before its provider's application exists (no `[capabilities.services.oauth]`
  yet): the daemon warns at start, its actions are served, and `connect` answers `503 oauth_not_configured` until it is set.
  Without OAuth, a person sets theirs with `account.connect { capability, account, settings? }` (an API key).
  `settings` are her own settings that are not secret (an AI's provider and model): readable back by her
  (`GET /accounts`), never by anyone else. `account.disconnect { capability }` takes her account away.
- **The caller's own, else the space's** (`account = "user_or_space"`, e.g. an AI: hers first, else the space's): a
  call that names no `instance` carries the caller's own account when she connected one, **with her own settings** in
  place of the installation's; otherwise (or when the call names an instance) the space's account, as with `space`.
  The body says which: `account_of = "user" | "space"` (`null` without account). Both `account.connect` and
  `account.set` / `capability.enable` with `account` apply; the capability must still be enabled where the call runs.
- **Secrets** are the account's fields. They are **write-only**: the schemas mark them `writeOnly`, the journal records
  `[secret]` in their place, an action carrying them never waits for an approval (it is denied instead of held), a
  Matrix message carrying them is refused (it would stay in the room's history: use the API), and they are **sealed**
  in Postgres (ChaCha20-Poly1305 with `[capabilities] secrets_key`, bound to their row). No route reads them back:
  `GET /_stroma/v1/capabilities/at/{node}` and `GET /_stroma/v1/accounts` give field names, where and when they were set.

## The call

Once the pipeline lets a call through (or once it is approved), the HTTP executor calls
`POST <url>/actions/<action>`:

```json
{ "v": 1, "call_id": "0193…", "action": "mail.send", "capability": "mail", "instance": "default",
  "node": { "id": "dupont~k3x9a2", "key": "k3x9a2", "name": "Dupont", "kind": "project" },
  "targets": {},
  "actor": { "user": "@tom:acme.example", "kind": "person" },   // an agent for Tom: "kind": "agent", "agent": "@…"
  "input": { "node": "dupont~k3x9a2", "to": "contact@bakery.fr", "subject": "Your homepage" },
  "settings": { "from": "studio@acme.example" },
  "account": { "smtp_url": "smtp://…" },
  "api": { "url": "https://stroma.acme.example/_stroma/v1", "token": "stcap_…", "expires_in": 300, "calls": ["space.create"] },
  "at_ms": 1765160000000 }
```

- **Signed**: `Stroma-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>." + body>` with the secret shared with that
  capability (`signing_secret` in the daemon's configuration). The capability refuses a missing or wrong signature, or
  one older than 5 minutes.
- **Idempotent**: `call_id` (also `Stroma-Call-Id` and `Idempotency-Key`) is the same on every retry and after an
  approval; a capability whose effect is not idempotent keeps the calls it did and answers a replay with the first
  result (the example does). The core runs an approved call once (`Pipeline::resume`).
- **Answer**: 2xx `{ "output": … }` → done, journaled with the output; 4xx `{ "error": … }` → failed, not retried; 5xx
  or no answer → retried twice with the same call ID, then failed.
- **Calling the graph back**: with `calls` in the manifest, `api.token` is a bounded token: the person, only those
  actions, a few minutes (`token_ttl_secs`). The capability calls `POST <api.url>/actions/space.create` with it like
  any client; anything else answers `403 out_of_scope`.
- **The device proof of the call** (D123): when the person sent the call from her own device (an encrypted request,
  rule R3), the token carries that proof to its sub-calls (`Proof::Carried`, naming the call): the device-only actions
  the capability declared in `calls` (the model's `device:` list, e.g. roles) run without asking her device again,
  as if she had sent them herself. Nothing more: her rights still decide each sub-call (a member's grant still waits
  for whoever may grant, `ask: propose`); a carried proof never decides an approval nor vouches (`approval.decide`,
  `member.vouch` need the device itself); a call asked with a session, or by an agent (for a person or for itself),
  carries nothing, so its device-only sub-calls wait for the person's own device (`202`) or are refused (an agent).
  The journal names the call: `actor_proof = {"via": "carried", "device", "identity", "call"}`, `actor.through` in
  `GET /calls`.
- **Preview** (dry run) never calls the capability: it says where the capability is enabled, what it would call, and,
  as `secrets` impacts, which account would be used (`secrets.used`, `secrets.missing`) or which spaces an account set
  would serve (`secrets.set`); field names only.

## A remote MCP server's tools

A capability can call the tools of another service's MCP server, for the person and with her account (the other way
round from Stroma's MCP server, [mcp.md](mcp.md), where an agent calls Stroma):
[`examples/capabilities/mcp-client`](../examples/capabilities/mcp-client). One generic service; each server is a fiche
(its manifest with `<name>.read`, private and never held, `<name>.write`, `approval = { by = "self", when = "agent" }`,
and `<name>.tools`; `mcp.toml` with the server and the frozen list of its tools, name, class and fingerprint). A tool
that is new or changed on the server is not exposed until an administrator accepts its fingerprint in the
installation's settings (`capability.enable`, `settings.reviewed`).

## Webhooks

A capability with `subscribe` is a subscriber of the change feed (`capability:<name>`, its own cursor). A change of a
subscribed type on a space where it is enabled is sent to `POST <url>/events` (`{ v, capability, seq, change }`, signed
the same way, `Stroma-Call-Id: change-<seq>`). At least once: the cursor moves only after a 2xx answer.

## Configuration

```toml
[capabilities]
secrets_key_file = "/run/secrets/stroma_capabilities_key"   # 64 hex characters (or STROMA_CAPABILITIES_KEY)
api_url = "https://stroma.acme.example/_stroma/v1"          # default: [api] public_url + /_stroma/v1
token_ttl_secs = 300
relay_tick_secs = 5
reads_in_encrypted = []

[[capabilities.services]]
manifest = "/etc/stroma/capabilities/send-email/capability.toml"
url = "http://send-email:8090"
signing_secret_file = "/run/secrets/mail_signing"           # at least 32 characters, shared with the service
public_url = "https://mail.acme.example"                    # optional: where browsers reach its widget

[capabilities.services.oauth]                               # only for a manifest with [oauth]; absent: connect answers oauth_not_configured
authorize_url = "https://provider.example/oauth/authorize"
token_url = "https://provider.example/oauth/token"
client_id = "…"
client_secret_file = "/run/secrets/provider_client_secret"
```

## Widgets

A manifest's `[widget]` is put by `@stroma` in the rooms of the spaces where the capability holds and in the command
rooms; it signs in as the person and calls the API, served on the capability's own origin (CORS answered for it). See
[widgets.md](widgets.md).

## Federation and encryption: designed for, not tested

Actors and accounts are full Matrix IDs from any homeserver; nothing reads the messages of a space's room. A
capability that would (`reads = ["messages"]`) is refused by default in encrypted rooms (unit test only).
