# HTTP API `/_stroma/v1`

Served by `stroma-daemon` (same listener as the application-service routes). Description (OpenAPI 3.1, with the shape
of every answer): `GET /_stroma/v1/openapi.json`, kept in the repository as [`openapi-v1.json`](openapi-v1.json) (a test
checks both agree). Action inputs: `actions/stroma/<id>/` (also `GET /_stroma/v1/actions`, with each action's `command`, `category`, `journal`, `executor`, `socle`, `depends_on`). Clients:
[`@matrix-stroma/sdk`](../sdk) (TypeScript, typed from this description) and `stroma` (the command line, below).

**Versions.** `/_stroma/v1` is the stable API (stroma-09). `/_stroma/v0` answers the same routes, as an alias kept while
URLs already handed out use it: the widgets' URLs in the rooms (`stroma_api`) and the OAuth redirect URI registered with
providers (`/_stroma/v0/accounts/callback`). A route never changes meaning within a version; a later version gets a new
prefix. `GET /version` says which: `{api: "1", prefix, aliases, server, event_ns}`.

## Signing in

1. The client asks the person's homeserver for an OpenID token:
   `POST /_matrix/client/v3/user/{userId}/openid/request_token` (a widget asks its client: `get_openid`).
2. `POST /_stroma/v1/login/openid` with that token (`{access_token, matrix_server_name, token_type, expires_in}`, and
   optionally `user_id`: who the client says is using it; a token of another account is then refused,
   `401 openid_mismatch`; widgets always send it).
   Stroma asks **the server named in the token** who it belongs to
   (`/_matrix/federation/v1/openid/userinfo`), and accepts only a user of that same server. The server is found
   as federation does (`[openid.servers]` override, else `.well-known/matrix/server`, else port 8448). Any homeserver
   works the same way: Stroma never assumes the person is local (designed for, not tested across servers: decision 9).
3. The answer `{token, user_id, expires_in}`: send `Authorization: Bearer <token>` (sessions live in memory:
   after a restart, sign in again; the SDK does it by itself).

How the client gets the Matrix token is its own business: local accounts sign in with MAS (password through the
compatibility login, or the OAuth 2.0 device grant: `signInWithPassword`, `signInWithDeviceCode` in the SDK); people of
other servers with their own server's token (`signInWithMatrix`).

## Routes

| Method and path | What |
|---|---|
| `GET /version` | `{api, prefix, aliases, server, event_ns}` (no session) |
| `POST /login/openid` | sign in (above) |
| `GET /whoami` | `{user_id, kind}` |
| `GET /kinds` | the active kind set |
| `GET /actions` | the catalog: `{actions: [{name, version, summary, mutates, input_schema, command, aliases, former_names, category, journal, executor, socle, depends_on, args}]}` (Stroma's own, capabilities', received ones) |
| `GET /actions/{name}` | one action of the catalog |
| `POST /action-packages` | a package (zip of an action's folder: multipart field `package`, or the zip as the body), checked and kept: `201 {upload, size, action: {id, version, command, …}, files}`; then `action.create` / `action.update` `{node, upload}` ([actions.md](actions.md)) |
| `GET /action-widgets/{id}/{path}` | a file of a received action's widget, on the widgets' origin only (`[widgets] origin`), never the API's |
| `POST /actions/{name}` | **the generic call** of any action of the catalog; body: its input (or `{"input": …}`) |
| `POST /preview/{name}` | `{structure: {action, node, changes[]}, impacts[], gate?}`: exact (run, then rolled back); `gate: {decision: hold, reason, approver, approvers[]}` when the call would wait for an approval |
| `GET /nodes/{ref}` | one node: `slug~key`, a former slug, the key alone, or an alias (a former identifier given at import, `slug_match: "alias"`, see `migration.md`) |
| `GET /tree?root=&cursor=&limit=` | depth-first list, children by name, `depth`, `parent` and `visibility` (set on the node itself: `private`, `internal`, `public`; the model's default when none was set) per entry; pages of `limit` (500, at most 2000), `next_cursor` |
| `GET /search?q=&root=&kind=&archived=&limit=` | spaces the person sees whose name or slug holds every word of `q` (or the key), with `path` (the names above); archived ones only with `archived=true`; `{nodes, total}`, at most `limit` (50, at most 500) |
| `GET /can?user=&permission=&node=` | `{user, permission, node, allowed, reason, path[]}` |
| `POST /can` | several checks for the signed-in person: body `{checks: [{permission, node}]}` (at most 100), answer `{user, results[]}` in the same order (below) |
| `GET /approvals` | the held calls the person may decide (pending; never for an agent), those waiting for herself included (`by: self`: her own device-only call asked with a session, her agent's call; `actor.agent` names the agent) |
| `GET /approvals/always[?node=]` | the person's agreements given for good (`approval.decide` with `always`): `{id, action, label, node, node_name, call_id, at_ms}`; with `node`, those on that space and the ones above it whose rights reach it; taken back by `approval.forget {id}` |
| `GET /approvals/{call_id}` | one held call with its `history` and `may_decide`, for who asked it or may decide it (else 404) |
| `GET /calls?cursor=&limit=` | the person's own journal, newest first; pages of `limit` (50, at most 500), `next_cursor` |
| `GET /calls/{call_id}` | one of the person's calls, with `held` (its approval) when it waited |
| `GET /channels`, `GET /channels/links?node=`, `GET /channels/identities` | the connector's accounts (id, platform, label, sheet of capabilities, contact), the live links of outside places to spaces the person sees, her linked outside accounts (stroma-20, [channels.md](channels.md)) |
| `GET /channels/hosts?node=`, `GET /channels/links/{id}/invite` | the hosts attached to a space or above it; a linked place's invitation link again (for who sees its space) |
| `GET /channels/link/{token}` | without a session (the one-time link is the proof): the channel and the outside account's name an application's linking page shows; nothing used |
| `GET /channels/connect/{token}`, `POST /channels/connect/{token} {node}` | without a session (the one-time link is the proof): the spaces a person who wrote `!connect` may connect the place to, each with who would see it without being a member; then `channel.link` as her |
| `POST /channels/{channel}/install {node}`, `POST /channels/{channel}/identity` | `{url}`: the service's installation in a host (its way back attaches the host) or its own sign-in (its way back links the person) |
| `GET /delegations?all=` | `{given, received}`: the delegations the account gave to agents and received as an agent, newest first; live ones unless `all=true` (stroma-12, [mcp.md](mcp.md)) |
| `GET /capabilities`, `GET /capabilities/at/{node}`, `GET /capabilities/{name}/where`, `GET /accounts`, `POST /accounts/{capability}/connect`, `GET /accounts/callback` | capabilities and accounts (below) |
| `GET /openapi.json` | the description |
| `GET /widgets/tree/{file}` | the Tree widget |
| `GET /widgets/sdk/{file}` | the widget SDK (`index.js`, `index.d.ts`), to any origin ([widgets](widgets.md)) |

A node: `{id, key, slug, name, kind, parents[], archived, archived_effective, hydration, room_id, origin, link,
version}`. A journaled call: `{call_id, action, actor: {user, kind, via: server|device, agent?}, input, status, reason, output,
at_ms}` (secrets journaled as `[secret]`; `agent`: the agent's own account when an agent called for `user`, stroma-10). A held call: `{call_id, action, actor, input, node, by: {permission}|{user},
reason, state, held_at_ms, expires_at_ms, decided_by, decided_at_ms, note, output, flow}`.

## Answers of `POST /actions/{name}`

| Status | Body | When |
|---|---|---|
| 200 | `{status: "done", call_id, node, changes[], output}` | done |
| 202 | `{status: "held", call_id, reason}` | suspended by the Gate (an approval; or the person's confirmation from their own device) |
| 400 | `code: invalid_input \| kind_not_offered` | the input does not match the schema |
| 401 | `code: unauthorized` | no session |
| 403 | `code: refused \| denied \| out_of_scope` | the Authorizer refused / the Gate denied, with the reason / a bounded token outside its `calls` |
| 404 | `code: unknown_action \| not_found` | |
| 409 | `code` of the rule: `cycle`, `kind_not_allowed`, `archived`, `room_taken`… | a rule of the graph |
| 503 | `code: store` | the database is unavailable |

Every call is journaled (`action_calls`), whatever its outcome. Reading (`/tree`, `/search`, `/nodes/{ref}`) shows only
what the person may `view` (stroma-authz); a hidden node answers 404. A held call is followed with `GET /calls/{id}`
until it is `done` or `failed` (`wait()` in the SDK).

**Deciding** a held call is the action `approval.decide` (`{call, decision: approve|reject, note?}`), device-only: sent
from the person's own verified device in their command center (rule R3), never with a session. The API lists
what to decide; the decision goes through the device (the SDK's `withDevice` and `commandRoom`).

## Roles and visibility (stroma-authz)

- `POST /actions/role.grant` `{node, user, role}`, `POST /actions/role.revoke` `{node, user}`,
  `POST /actions/space.set_visibility` `{node, visibility}`: through the same write path. 409 `conflict` when
  the last owner of a root would go.
- `GET /can?user=<@id or localpart>&permission=<p>&node=<ref>`: `{user, permission, node, allowed, reason, path[]}`.
- `POST /can` `{checks: [{permission, node}, …]}`: the questions a page asks at once (a client showing a space's
  gestures), in one request rather than one `GET /can` each (D121: several at once ran a small deployment's database
  pool dry, `503`). For the signed-in person only (a check naming `user` is refused, `400`), at most 100 checks
  (`400` beyond). Answer `{user, results: [{permission, node, allowed, reason, path[], code?}]}` in the order asked;
  the spaces are resolved together and their visibility asked once; a space unknown or hidden answers `allowed: false,
  code: "not_found"` alike, the request itself still `200`. SDK: `canMany([{permission, node}])`.

## Capabilities (stroma-capabilities)

See `capabilities.md`. A capability's actions are in `GET /actions` and run with `POST /actions/{name}` like the others.

- `POST /actions/capability.enable` (formerly `action.enable`, still accepted) `{node, capability, instance?, settings?, account?}`, `capability.disable`
  `{node, capability, instance?}`, `capability.copy` `{node, capability, instance?, to}` (manage on both; its account sealed
  again by Stroma), `account.set` `{node, capability, instance?, account}`, `account.connect`
  `{capability, account, settings?}`, `account.disconnect` `{capability}`: `account` is write-only (journaled as
  `[secret]`, never answered back).
- `GET /capabilities`: the loaded manifests. `GET /capabilities/at/{node}` (needs `view`): each instance holding there,
  enabled or not, where, its settings, and its account (where it was set, field names).
- `GET /accounts`: your own accounts (capability, field names, your own settings). `POST /accounts/{capability}/connect`:
  `{authorize_url, redirect_uri}` (OAuth); `GET /accounts/callback?state&code`: the provider's redirect.
- `GET /capabilities/{name}/where`: the spaces the caller sees where `name` is enabled (`{capability, spaces: [{node, id,
  name, kind, instance}]}`): a widget opened in a command center lets the person pick one.
- `GET /capabilities` gives each manifest's `widget` with the URL browsers reach (stroma-08).
- A **bounded token** (`stcap_…`, handed to a capability with a call, its `api.url` on `/_stroma/v1`) reads like any
  session but calls only the actions its capability declared (`calls`): any other answers `403 {code: "out_of_scope"}`.
  When the person sent the call from her own device, the token carries that proof to these sub-calls (D123,
  [capabilities.md](capabilities.md)); journaled with `actor.via: device` and `actor.through: <the capability's call>`.

## Widgets (stroma-08)

See `widgets.md`. Cross-origin calls (CORS) are answered for the origins of the capabilities' widgets and
`[api] cors_origins` only (`Authorization: Bearer`, never cookies).

- `POST /actions/access.request` `{node, permission?, reason?}` (needs `view`): the holders of `grant` there are told in
  their command centers (`output.asked`); nothing is granted.
- A device-only action (the model's `device:`) asked with a session answers `202 held` with the reason `… needs your own
  device: confirm it in your command center`; it runs once the person approves there.

## Agents and MCP (stroma-mcp)

See [`mcp.md`](mcp.md). The MCP server is `/_stroma/mcp` (not under `/_stroma/v1`); its tools call these routes in-process.

- An account that is an agent (`@<prefix>agent_*`, `agent.register`, `[agents] users`) signs in to the API as `kind: agent`
  (its own rights only; it acts for people through MCP).
- `POST /actions/delegation.grant` `{agent, node, actions[], until? | duration?, note?}`: device-only (202 held until the person
  confirms from their device); `delegation.revoke` `{id} | {agent}`; `agent.register` `{note?}`, `agent.unregister`; `agent.mandate` `{node, on}` (her account mandate, `[agents.mandate]`:
see docs/mcp.md).
- `GET /delegations`: `{given: [Delegation], received: [Delegation]}`, a delegation being `{id, from, agent, node, actions,
  note, created_at_ms, expires_at_ms, revoked_at_ms, live}`; `all=true` adds the revoked and expired ones.
- OAuth 2.1 for MCP clients: `/.well-known/oauth-protected-resource/_stroma/mcp`, `/.well-known/oauth-authorization-server/_stroma/oauth`,
  `/_stroma/oauth/{register,authorize,token,revoke}`. MCP tokens are refused by the API, API sessions by MCP.

## Channels (stroma-channels)

Actions: `channel.link {node, channel, place}`, `channel.unlink {node, channel?, place?}`, `channel.create_place {node,
channel, name?}` (manage), `channel.attach_host` / `channel.detach_host` (manage; attaching needs the installation's
one-time proof), `identity.bind` (device-only: made by the linking page), `identity.unbind {channel}` (one's own),
`channel.admit` (internal: the connector, for who linked the place). A channel is an account of the connector in the
configuration (`[[channels.accounts]] id`). See [channels.md](channels.md).

## Command line

`stroma` talks to the API with `--api` (`STROMA_API_URL`: an origin gets `/_stroma/v1`), `--homeserver`
(`STROMA_HOMESERVER_URL`) and a Matrix access token (`STROMA_MATRIX_TOKEN` or `--token-file`): it signs in exactly like
a widget. Options may come before or after the command.

| Command | What |
|---|---|
| `stroma init <name> [--kind organization] [--visibility v]` | a new organisation (a root space); prints its ID |
| `stroma nodes get <node>` / `create <name> --kind k [--parent n]` / `rename <node> <name>` / `move <node> --to n [--from n] [--dry-run]` / `set-kind <node> <kind>` / `archive <node>` / `restore <node>` | spaces |
| `stroma tree [--root n]`, `stroma search <words> [--root n] [--kind k]` | reading |
| `stroma grant <node> <user> <role>`, `stroma revoke <node> <user>`, `stroma can <user> <permission> <node>` | rights (`can` exits 1 when not) |
| `stroma capabilities [<node>]`, `stroma enable <node> <capability> [--instance i] [--settings '<json>'] [--account-file f.json]`, `stroma disable …` | capabilities (the account read from a file, never from the command line) |
| `stroma approvals [<call>]`, `stroma calls [<call>] [--limit n]` | what to decide; one's journal |
| `stroma delegate <agent> <node> <action>… [--until d \| --duration d] [--note t]`, `stroma delegate list [--all]`, `stroma delegate revoke <dlg_id \| @agent>` | delegations to agents (a grant through the API waits for your device's confirmation) |
| `stroma call <action> '<json>'` or `stroma call <action> key=value…`, `stroma preview …` | **any action of the catalog** (a value that reads as JSON is taken as such) |
| `stroma actions [<action>]`, `stroma kinds`, `stroma whoami` | the catalog |

Next to the daemon, without signing in:

- `stroma install <capability.toml> --url <service url> [--secret-file f] [--public-url u]`: checks the manifest as the
  daemon loads it, writes a signing secret if the file does not exist (owner only) and prints the
  `[[capabilities.services]]` entry to add (the daemon loads manifests from files: restart it). Enabling the capability
  on a space is then `stroma enable`.
- `stroma export --config <daemon.toml> --node <ref> --as <@owner> --out <package.json | ->` and `stroma transfer
  keygen|key|list|history|receipt|close|rollback|purge`: a branch moved to another Stroma ([transfer.md](transfer.md)).
- `stroma remote servers|offer|accept|list|unlink|sync --config <daemon.toml>`: a node whose parent is held by another
  Stroma ([remote.md](remote.md)). The daemon serves `POST /_stroma/remote/v1/roles` and `/_stroma/remote/v1/confirm` to
  the other Stroma (no session: signed requests).
- `stroma rebuild --config <daemon.toml> [--fix]`: recomputes what Postgres derives and compares: the ancestors table
  from the edges, and the OpenFGA tuples when OpenFGA is configured (as `stroma authz compare`); `--fix` writes the
  difference (the tables locked meanwhile). One JSON report; exit 0 when nothing differs (or once fixed).
- `stroma register …` (the application-service file), `stroma authz compare | model` (see `authz.md`).
