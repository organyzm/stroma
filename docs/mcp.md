# Agents and the MCP server (stroma-mcp)

An AI agent acts for a Matrix user: **never beyond that user's rights, and only within what the user delegated**. Three
parts: the agent's own account, delegations sent by people, and the MCP server the agent talks to.

## The agent's own account

An agent never uses a person's account or token. It is one of:

- an account of Stroma's agent namespace, `@<user_prefix>agent_*` on Stroma's server (`@stroma_agent_claude:acme.example`):
  inside the application service's exclusive namespace, nobody else can hold such an ID (Stroma recognises them; creating
  them is left to the operator for now, see ECARTS). The operator registers it with the `as_token`
  (`m.login.application_service`, `inhibit_login: true`: no device, no password) and asks its OpenID token the same way
  (`POST /user/<agent>/openid/request_token?user_id=<agent>`), to exchange it for an MCP token (below); the agent gets
  the MCP token, never the `as_token` ([tutorial 5](tutorials/05-mcp-agent.md));
- an ordinary account of any homeserver that declared itself an agent: `agent.register`, called by the account itself
  (`agent.unregister` undoes it and withdraws every delegation to it);
- the configuration's `[agents] users`: the list of stroma-06, kept as a **fallback** (the daemon logs it at start-up).

An agent account never approves anything and is never asked to (the core refuses its decisions; the approval flows skip it).

## Delegations

```json
// delegation.grant, from Tom's own verified device (his command center, or the SDK's withDevice)
{ "agent": "@stroma_agent_claude:acme.example", "node": "website-redesign~k3x9a2",
  "actions": ["space.view", "space.create", "github.*"], "until": "2027-01-31" }
```

- **Scope**: an agent, a node (the delegation holds there and below), actions (names, `prefix.*` or `*`), a deadline
  (`until`: a date or an RFC 3339 instant, or `duration`: `90s`, `8h`, `30d`; 30 days by default, 366 at most). Several
  delegations for several nodes. The answer gives its id (`dlg_…`).
- **From a device**: `delegation.grant` is device-only in `stroma/default` (`device:`): asked through the API, it waits for
  the person's confirmation from their own verified device (202, as every device-only action).
- **Never more than the person's rights**: the model asks `delegate` (every role) on the node; the agent's calls are then
  authorized **as the person, at every call**: rights the person loses, the agent loses too. A delegated `role.grant` does
  not let a member grant roles.
- **Never delegated, never offered to an agent**: `account.*` and every action with a write-only field (`capability.enable`
  with its `account`): the secret would pass through the agent's model; `approval.decide` (an agent never approves),
  `member.vouch`, `delegation.*` and `agent.*` (an agent never delegates).
- `delegation.revoke` `{id}` or `{agent}`: at once, from any entry (the person, or the agent giving one up).
- **Reading them**: `GET /_stroma/v1/delegations` answers `{given, received}`: what the signed-in account delegated, and
  what it received as an agent (live ones; `all=true` adds the ended ones). In the SDK `delegations.list()`,
  `delegations.grant(agent, node, actions, {until | duration, note})` (from the device given with `withDevice`, else held
  for the person's confirmation) and `delegations.revoke(id | agent)`; on the command line `stroma delegate <agent> <node>
  <action>…`, `stroma delegate list [--all]`, `stroma delegate revoke <dlg_id | @agent>`.

## What happens to an agent's call

The agent's call carries `Actor { user: the person, kind: agent, agent: the agent's account }`. The write path is the same
as for anyone; the **delegation Gate** sits outermost:

| The call | Answer |
|---|---|
| beyond the person's rights | refused by the Authorizer (403 `refused`), before any Gate |
| an action never for an agent | denied (403 `denied`) |
| no live delegation from the person to this agent (none, revoked, expired) | denied, with the reason |
| within a live delegation: the action, and every node it names under that delegation's node | the model decides: runs, or waits where the model's `approvals:` apply (an agent always waits there) |
| outside the delegations (another action, another space) | **held for the person** (`by: self`, the default flow: asked in their command center, approved from their verified device); denied instead when the model would also make it wait for someone else (one wait at a time) |

**Presence** (`[agents] present_acts`, empty by default): an agent present in a space by a role of its own there (an
assistant per space, given its role by the space's admins and taken back to switch it off) runs those actions there for
the person it names in `on_behalf_of`, **without her delegation**, when both she (the Authorizer, before any Gate) and
the agent itself (its own roles, asked as `Actor::agent`) may, on every node the call names. Without a delegation,
anything else (another action, a space where its own role does not hold) is held for that person (`by: self`) as
outside a delegation, instead of being denied; beyond her rights it is refused. The call is journaled in her name with
the agent, as under a delegation, and `get_call` reads it for the person named. Never `*` (`prefix.*` at most):
the actions never offered to an agent stay denied.

A **device-only** action (the model's `device:`) asked by an agent for a person (through a delegation or its presence) is
held until that person confirms it from her own verified device, as when she asks it from a session (when
`[requests]` confirms such calls); when the model makes it wait anyway (its `approvals:`, for her or for who holds a
permission there), that one wait, decided from a verified device; never `approval.decide` nor `member.vouch`, never
for an agent calling for itself.

```toml
[agents]
present_acts = ["memory.read", "memory.write", "ai.*"]
```

**Account mandate** (`[agents.mandate]`, unset by default; needs `[agents] node_agent`): a person's own root (a kind
`root_kind`, e.g. her account) and its private places (`places`, e.g. its private spaces and her spaces of a channel)
are hers alone. Called from one of them - the agent is the node's own agent of a place of those kinds, not archived,
under (or being) a root of that kind, and the person is the only human with a role on that place and on that root -
the agent acts for her with **all her rights, in every space she has access to**: the inner Gate decides as for her
(the Authorizer judged her rights before any Gate), and a wait the model sets for her own agreement at level `server`
(`approvals: {by: self, confirm: server}`) runs at once; a wait for her own device (level `device`, the model's
`device:`) or for someone else stays, and the actions never offered to an agent stay denied. From any other place
(a space she shares, another person's): nothing changes. On by default (`default_on`); the person turns it off and
on herself with `agent.mandate {node: <her root>, on}` (never an agent, never someone else's root): each switch is a
row `mdt_…` of `delegations` from her to her root's own agent (no migration), the latest one telling; these rows are
never taken for ordinary delegations, `GET /delegations` shows them with `mandate: true`. Under the mandate,
`tools/list` for her (without `node`: every action offered to agents; with `node`: what she may ask there) says so in
its result's `_meta` (`stroma/mandate`: `holds`, `root`, `place`, or why not), `whoami {on_behalf_of}` too, and the reads
(`get_tree`, `search_spaces`, `get_space`, `capabilities_at`) read any space as she sees it (`get_tree` without
`root`: her whole tree).

```toml
[agents]
node_agent = "@assistant-{key}:example.org"
[agents.mandate]
root_kind = "account"
places = ["account", "private", "signal", "discord"]
default_on = true
```

Every call is journaled: `action_calls.actor` is the person, `actor_agent` the agent; `GET /calls` shows the person's
journal with `actor.agent` on their agents' calls. The person's command center says *"your agent @… asks …"*.

## The MCP server

`/_stroma/mcp`, the streamable HTTP transport of the Model Context Protocol (versions 2025-11-25, 2025-06-18, 2025-03-26):
JSON answers, sessions (`Mcp-Session-Id`), no server-sent stream (`GET` answers 405), `Origin` checked (browsers: Stroma's
own origin and `[mcp] allowed_origins`).

```json
{ "mcpServers": { "acme": { "url": "https://stroma.acme.example/_stroma/mcp" } } }
```

**Tools**, generated from the catalog and the OpenAPI description, for the signed-in agent:

- one tool per action that is delegated to it (by anyone, live) and offered to agents (`space.create` → `space_create`),
  with the action's input schema plus `on_behalf_of` (needed only when several people delegated to it), and in its
  `_meta`: `stroma/action`, `stroma/label`, `stroma/category`, `stroma/executor`, `stroma/mutates`;
- **for a person, on a space**: `tools/list` with `on_behalf_of` and `node` (in its params, or in their `_meta` as
  `stroma/on_behalf_of`, `stroma/node`) lists the actions the agent may ask for her (delegated by her, or any when
  `present_acts` is set: held for her outside them), only those she may ask there as the model says: the
  permission it asks on each space the action names (that space; for an action with a `kind` field, any kind),
  enough to propose it counts, the action's kinds, a capability enabled there; recalculated at each call. A space she
  does not see: an error. What a real call says (which role is given, one per person...) is still checked when it runs;
- `call_action` / `preview_action` `{action, input}`: any other action (what was not delegated waits for the person),
  `list_actions` (with `delegated` per action);
- reads from the OpenAPI description, limited to the delegated spaces and below, as the person sees them: `get_tree`,
  `search_spaces`, `get_space`, `capabilities_at`, `get_kinds`; without a delegation, under presence, a space the
  agent may view by a role of its own (named: `node`, `root`), as she sees it;
- `get_call` `{call_id, wait_seconds}` and `list_calls`: the agent's own calls (a held call is followed until done);
  `whoami`: the agent and its live delegations. No tool lists or decides approvals.

**Resources** (`resources/list`, `resources/read`): the documents the deployment serves to every MCP client,
`[[mcp.resources]]` (e.g. what the application built on Stroma is and how it is used), read from their file at each
read; none by default.

Every tool runs through `/_stroma/v1` in-process, with a one-minute session of the person marked as this agent: the same
routes, answers (`200 done`, `202 held`, `4xx code`), write path and journal as any client.

## Signing in (OAuth 2.1)

Stroma is the protected resource and the authorization server of its own tokens:

- `POST /_stroma/mcp` without a token: `401`, `WWW-Authenticate: Bearer resource_metadata="<public_url>/.well-known/oauth-protected-resource/_stroma/mcp"`;
- `/.well-known/oauth-protected-resource/_stroma/mcp` (RFC 9728) names the issuer `<public_url>/_stroma/oauth`, whose metadata
  is at `/.well-known/oauth-authorization-server/_stroma/oauth` (RFC 8414; also under the issuer's own path);
- `/_stroma/oauth/register`: dynamic client registration (RFC 7591), public clients only (redirect URIs: https, http on a
  loopback address, or a private-use scheme);
- `/_stroma/oauth/authorize`: authorization code with **PKCE S256 only**, `resource` (RFC 8707) must be the MCP URL; a page
  asks to sign in with the **agent's own** account;
- `/_stroma/oauth/token`: `authorization_code` (PKCE checked), `refresh_token` (rotated at each use, stored hashed in
  Postgres, 30 days), and the **token exchange** (RFC 8693) below; `/_stroma/oauth/revoke`.

A reverse proxy in front of Stroma routes `/_stroma/` **and** `/.well-known/oauth-protected-resource`,
`/.well-known/oauth-authorization-server` (and `/.well-known/openid-configuration/_stroma`) to it: MCP clients look for the
metadata there.

Access tokens (`stmcp_…`, one hour) are valid on `/_stroma/mcp` only: an API session is refused there, and an MCP token is
not an API session. Stroma keeps no Matrix token.

How the account is proved:

| Accounts | How |
|---|---|
| local accounts (`[mcp.mas]`) | Stroma is a client of MAS (authorization code + PKCE), asks the homeserver who the MAS token belongs to (`whoami`), then revokes that token |
| any homeserver (`[mcp] matrix_sso`, designed for, not tested across servers) | the server's SSO redirect gives a login token, exchanged for an access token that asks the server for an OpenID token, checked with the account's **own** server as `login/openid` does; the access token is logged out at once |
| agents without a browser | token exchange: `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, `subject_token` = a Matrix OpenID token of the agent's account, `subject_token_type=urn:stroma:params:oauth:token-type:matrix-openid`, `matrix_server_name`; checked with that account's server (any homeserver); an access token, no refresh token |

## Configuration

```toml
[mcp]                       # served when [api] public_url is set
enabled = true
access_ttl_secs = 3600
refresh_ttl_days = 30
matrix_sso = true           # accounts of other homeservers (SSO + OpenID)
allowed_origins = []        # browser origins besides [api] public_url
# client_urls = { "other.example" = "https://matrix.other.example" }   # instead of .well-known/matrix/client

[[mcp.resources]]           # documents for every MCP client (or resources = [{...}, ...] on one line)
uri = "acme://guide"
name = "Acme guide"
description = "What Acme is and where each gesture is."
mime_type = "text/markdown" # the default
path = "/etc/stroma/acme/guide.md"

[mcp.mas]                   # local accounts: a static client of MAS
issuer = "https://auth.acme.example/"
internal_url = "http://mas:8080"     # optional: where the daemon reaches MAS
client_id = "01J…"                    # client_auth_method: client_secret_post,
client_secret_file = "/run/secrets/mcp_mas_secret"   # redirect <public_url>/_stroma/oauth/mas/callback
```

## Federation (designed for, not tested)

Delegators and agents are full Matrix IDs of any homeserver; an agent of another server signs in through its own server
(SSO and an OpenID check, or the token exchange of its OpenID token), never through ours. Nothing assumes a local account.
