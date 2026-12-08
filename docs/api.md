# HTTP API `/_stroma/v0`

Served by `stroma-daemon` (same listener as the application-service routes). Description:
`GET /_stroma/v0/openapi.json`. Action inputs: `schemas/actions/` (also `GET /_stroma/v0/actions`).

## Signing in

1. The client asks the person's homeserver for an OpenID token:
   `POST /_matrix/client/v3/user/{userId}/openid/request_token` (a widget asks its client: `get_openid`).
2. `POST /_stroma/v0/login/openid` with that token (`{access_token, matrix_server_name, token_type, expires_in}`, and
   optionally `user_id`: who the client says is using it; a token of another account is then refused,
   `401 openid_mismatch`; widgets always send it).
   Stroma asks **the server named in the token** who it belongs to
   (`/_matrix/federation/v1/openid/userinfo`), and accepts only a user of that same server. The server is found
   as federation does (`[openid.servers]` override, else `.well-known/matrix/server`, else port 8448).
3. The answer `{token, user_id, expires_in}`: send `Authorization: Bearer <token>` (sessions live in memory:
   after a restart, sign in again).

## Routes

| Method and path | What |
|---|---|
| `POST /login/openid` | sign in (above) |
| `GET /whoami` | `{user_id, kind}` |
| `GET /kinds` | the active kind set |
| `GET /actions` | the catalog: `{actions: [{name, version, summary, mutates, input_schema}]}` |
| `POST /actions/{name}` | run an action; body: its input (or `{"input": …}`) |
| `POST /preview/{name}` | `{structure: {action, node, changes[]}, impacts[], gate?}`: exact (run, then rolled back); `gate: {decision: hold, reason, approver, approvers[]}` when the call would wait for an approval |
| `GET /nodes/{ref}` | one node: `slug~key`, a former slug, or the key alone |
| `GET /tree?root=&cursor=&limit=` | depth-first list, children by name, `depth` and `parent` per entry; pages of `limit` (500, at most 2000), `next_cursor` |
| `GET /widgets/tree/{file}` | the Tree widget |
| `GET /widgets/sdk/{file}` | the widget SDK (`index.js`, `index.d.ts`), to any origin ([widgets](widgets.md)) |

A node: `{id, key, slug, name, kind, parents[], archived, archived_effective, hydration, room_id, origin, link,
version}`.

## Answers of `POST /actions/{name}`

| Status | Body | When |
|---|---|---|
| 200 | `{status: "done", call_id, node, changes[], output}` | done |
| 202 | `{status: "held", call_id, reason}` | suspended by the Gate (approval, stroma-approval) |
| 400 | `code: invalid_input \| kind_not_offered` | the input does not match the schema |
| 401 | `code: unauthorized` | no session |
| 403 | `code: refused \| denied` | the Authorizer refused / the Gate denied, with the reason |
| 404 | `code: unknown_action \| not_found` | |
| 409 | `code` of the rule: `cycle`, `kind_not_allowed`, `archived`, `room_taken`… | a rule of the graph |
| 503 | `code: store` | the database is unavailable |

Every call is journaled (`action_calls`), whatever its outcome. Reading (`/tree`, `/nodes/{ref}`) shows only what
the person may `view` (stroma-authz); a hidden node answers 404.

## Roles and visibility (stroma-authz)

- `POST /actions/role.grant` `{node, user, role}`, `POST /actions/role.revoke` `{node, user}`,
  `POST /actions/space.set_visibility` `{node, visibility}`: through the same write path. 409 `conflict` when
  the last owner of a root would go.
- `GET /can?user=<@id or localpart>&permission=<p>&node=<ref>`: `{user, permission, node, allowed, reason, path[]}`.

## Capabilities (stroma-capabilities)

See `capabilities.md`. A capability's actions are in `GET /actions` and run with `POST /actions/{name}` like the others.

- `POST /actions/capability.enable` `{node, capability, instance?, settings?, account?}`, `capability.disable`
  `{node, capability, instance?}`, `account.set` `{node, capability, instance?, account}`, `account.connect`
  `{capability, account}`: `account` is write-only (journaled as `[secret]`, never answered back).
- `GET /capabilities`: the loaded manifests. `GET /capabilities/at/{node}` (needs `view`): each instance holding there,
  enabled or not, where, its settings, and its account (where it was set, field names).
- `GET /accounts`: your own accounts (capability, field names). `POST /accounts/{capability}/connect`:
  `{authorize_url, redirect_uri}` (OAuth); `GET /accounts/callback?state&code`: the provider's redirect.
- `GET /capabilities/{name}/where`: the spaces the caller sees where `name` is enabled (`{capability, spaces: [{node, id,
  name, kind, instance}]}`): a widget opened in a command room lets the person pick one.
- `GET /capabilities` gives each manifest's `widget` with the URL browsers reach (stroma-08).
- A **bounded token** (`stcap_…`, handed to a capability with a call) reads like any session but calls only the actions
  its capability declared (`calls`): any other answers `403 {code: "out_of_scope"}`.

## Widgets (stroma-08)

See `widgets.md`. Cross-origin calls (CORS) are answered for the origins of the capabilities' widgets and
`[api] cors_origins` only (`Authorization: Bearer`, never cookies).

- `POST /actions/access.request` `{node, permission?, reason?}` (needs `view`): the holders of `grant` there are told in
  their command rooms (`output.asked`); nothing is granted.
- A device-only action (the model's `device:`) asked with a session answers `202 held` with the reason `… needs your own
  device: confirm it in your encrypted command room`; it runs once the person approves there.

## Command line

`stroma tree | call <action> '<json>' | preview <action> '<json>' | kinds | whoami | can <user> <permission> <node>` with `--api`
(`STROMA_API_URL`), `--homeserver` (`STROMA_HOMESERVER_URL`) and a Matrix access token (`STROMA_MATRIX_TOKEN` or
`--token-file`): it signs in exactly like a widget. `stroma authz compare --config <daemon.toml> [--fix]` and
`stroma authz model [--file <model.yaml>]` work on the model directly (see `authz.md`).
