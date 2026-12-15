# Architecture

Stroma is a Matrix **application service** (account `@stroma`, exclusive namespace `@stroma` and `@stroma_*`, no room or alias namespace).
**Postgres is the source of truth**; Matrix is a projection of it, corrected by reconciliation.

## Layout

```
crates/
  stroma-graph/    pure domain: ns.rs (EVENT_NS), ids.rs, actor.rs, node.rs, kinds.rs,
                   change.rs, ancestors.rs, preview.rs, rules/{cycles,kinds,archive}.rs, import.rs (stroma.import.v1),
                   actions.rs (space.* actions + built-in executor), ports/{store,impacts,kinds}.rs
  stroma-store/    Postgres: migrations 0001_nodes 0002_edges 0003_ancestors 0004_slug_history
                   0005_kindsets 0006_outbox 0007_calls 0008_appservice_inbox 0009_matrix 0010_authz
                   0011_requests 0012_held_calls 0013_capabilities 0014_calls_by_actor 0015_node_aliases … 0021_received_actions;
                   pg_store.rs, packages.rs (received actions), ancestors.rs,
                   locks.rs (advisory lock per root), outbox.rs (cursor per subscriber), rebuild.rs (stroma rebuild)
  stroma-actions/  manifest.rs (action.toml, the socle embedded by build.rs), catalog.rs, descriptor.rs, pipeline.rs,
                   executor.rs (builtin), reads.rs (space.view/list/tree, action.list), composed.rs (executor actions),
                   received.rs (action.create/update/revoke, packages),
                   held.rs (held calls: decisions, resume, expiry), journal.rs, say.rs (what Stroma says, in words),
                   ports/{authorizer,gate,access,widgets,names}.rs
  stroma-matrix/   transport/{mod,appservice}.rs (+ bot.rs later), events.rs,
                   projection/{hydrate,space_links,membership,reconcile}.rs, adopt.rs,
                   dm_commands.rs, levels.rs
  stroma-authz/    model.rs (YAML, extends, invariants), compile.rs (OpenFGA model), engine.rs
                   (evaluation over Postgres), store/{mem,pg}.rs (roles, visibility, log, mirror),
                   authorizer.rs, executor.rs (role.*, space.set_visibility), tuples.rs (writer),
                   rooms.rs (membership from roles), impacts.rs, import.rs (v0 levels), compare.rs, fga.rs
  stroma-api/      routes/{nodes,tree,search,actions,preview,kinds,can,approvals,calls}.rs, auth/openid.rs,
                   openapi.rs (OpenAPI 3.1, = docs/openapi-v1.json), widgets.rs (Tree, Actions and its socle screens, SDK, fonts), cors.rs (the widgets'
                   origins); /_stroma/v1, /_stroma/v0 an alias (versioned())
  stroma-daemon/   main.rs, config.rs, wiring.rs (chooses implementations), workers.rs, health.rs,
                   import.rs (`stroma import`: roles, capabilities, accounts, command rooms with the nodes),
                   instance.rs (the instance's settings by actions: instance.setup/done, kinds.set, model.set/preview,
                   flow.*; the owners named at installation), setup.rs (the first start: the questionnaire in each
                   owner's Impulse, Stroma's verification request), flows.rs (flows of actions: triggers, cron, run as
                   @stroma)
  stroma-cli/      the `stroma` command: init.rs (`stroma init`, the installation), api.rs (/_stroma/v1), ops.rs
                   (install, rebuild, owner: the rescue), authz.rs, register.rs
  stroma-requests/ trust.rs (rule R3), request.rs (lifecycle, names, journal lines), store.rs (rooms,
                   request_log, identities), gate.rs (device-only actions), vouch.rs (member.vouch),
                   device.rs (MSC4190 device, loopback proxy), client.rs (matrix-sdk device), verify.rs (page)
  stroma-approval/ gate.rs (Hold for the model's approvals), flow.rs (format stroma.flow.v1), rules.rs (rules,
                   flows, delays), runner.rs (plays the flows: ask, remind, notify, expire, cancel), access.rs
                   (access.request: the holders of grant told)
  stroma-capabilities/ manifest.rs (capability.toml), registry.rs, executor.rs (HTTP, signed), mgmt.rs
                   (capability.enable/disable, formerly action.enable/disable/copy, account.set/connect), gate.rs (enabled here or above, reads), resolve.rs
                   (nearest installation, instances), seal.rs (sealed accounts), sign.rs (HMAC signature), store.rs
                   (installs, accounts: Postgres, memory), impacts.rs (secrets), relay.rs (webhooks), oauth.rs, api.rs,
                   widgets.rs (the widgets of capabilities, for the projection)
  stroma-mcp/      agents.rs (which accounts are agents), delegation.rs (delegation.grant/revoke, agent.register/
                   unregister, never for agents), gate.rs (the delegation Gate), store.rs (delegations, agents, OAuth clients
                   and refresh tokens: Postgres, memory), oauth.rs (OAuth 2.1: metadata, registration, PKCE, MAS, any
                   homeserver, token exchange), server.rs (MCP, streamable HTTP), tools.rs (tools from the catalog and the
                   OpenAPI description)
stroma-channels/ (stroma-20) model.rs (the common model of messages), caps.rs (the sheet of capabilities), adapter.rs,
                   adapters/{fake,discord,signal}.rs, connector.rs (outside <-> Matrix, commands, the agent's call,
                   private places), executor.rs (channel.*, identity.*), store.rs (links, identities, hosts: Postgres,
                   memory), matrix.rs (as a guest of the namespace or as the person, MAS), seal.rs, web.rs (pages, API)
actions/         stroma/<id>/ (action.toml, input.schema.json, widget/screen.js): every action Stroma ships, one
                 folder each, with its screen in the Actions widget (Apache-2.0)
kinds/           simple.yaml, organyzm.yaml
schemas/         state events, flows, import, API (Apache-2.0)
widgets/action/  "Actions" widget (one app, a screen per action; kit.js, form.js)
widgets/tree/    "Tree" widget          widgets/sdk/ (@matrix-stroma/widget-sdk)
sdk/             @matrix-stroma/sdk (TypeScript, Apache-2.0): client.ts (on the widget SDK's Session), generated.ts (from
                 docs/openapi-v1.json and actions/stroma/), capability.ts + serve.ts, device.ts, cli.ts (stroma-sdk)
deploy/          daemon configuration, registration example
bench/           end-to-end series (run on the VPS)
docs/            architecture.md, events.md, api.md, ECARTS.md, adr/
models/          default.yaml (stroma/default), default.tests.yaml, flows/ (the default flows: approval.yaml,
                 setup.yaml, reconcile.yaml, news.yaml)
examples/        capabilities/send-email (a capability in plain Python, the bench's mail), capabilities/tickets
                 (TypeScript, @matrix-stroma/sdk, the SDK series)
ci/              checks run by the CI (dependency direction, event namespace, npm packages)
```

Done (stroma-03): `stroma-graph`, `stroma-store`, `stroma-actions` (the tree, its Postgres store, the single
write path), `stroma-matrix` (application service, projection, reconciliation, adoption, commands, the v0
power-level Authorizer, since replaced), `stroma-api` (`/_stroma/v0`, OpenID sign-in, the Tree widget),
`stroma-daemon` (configuration, wiring, workers, health) and `stroma-cli` (`stroma register`, API commands).
Done (stroma-04): `stroma-authz`, the model and its two outputs (OpenFGA tuples, room membership), see
`authz.md`. Done (stroma-05): `stroma-requests`, requests from devices, see `requests.md`. Done (stroma-06): held calls in
`stroma-actions` and `stroma-approval`, human approval, see `approval.md`. Done (stroma-07): `stroma-capabilities`, actions
on the outside world served by signed HTTP endpoints, with their accounts, see `capabilities.md`. Done (stroma-08):
`widgets/sdk` (`@matrix-stroma/widget-sdk`), the widgets of capabilities in the rooms, the Tree widget on the SDK, see
`widgets.md`. Done (stroma-09): the stable API `/_stroma/v1` (`api.md`, `openapi-v1.json`), `sdk/` (`@matrix-stroma/sdk`) and
the `stroma` command line. Done (oz-stroma-01): `stroma import`, an existing graph brought in at once, with aliases
(former identifiers), see `migration.md`. Done (stroma-10): `stroma-mcp`, agents with their own accounts, delegations and
their Gate, the MCP server on `/_stroma/mcp` and OAuth 2.1 for MCP clients, see `mcp.md`. Crates marked with a number are
created by that chantier, not before. See also `events.md` and
`api.md`.

## Dependency direction

```
stroma-graph  <-  stroma-store  <-  stroma-actions  <-  (stroma-matrix, stroma-api)  <-  (stroma-authz, stroma-requests, stroma-approval, stroma-capabilities, stroma-mcp)  <-  stroma-daemon  <-  stroma-cli
```

- `stroma-graph` depends on **no** other `stroma-*` crate: pure domain, no I/O.
- `stroma-store` depends only on `stroma-graph` (it implements the graph's store port).
- A crate never depends on a crate of a higher layer. `stroma-daemon` is the only place that
  chooses implementations (`wiring.rs`).
- `stroma-authz` sits above `stroma-matrix` (one of its outputs is room membership); the Matrix side and the
  API reach it through the `Access` port of `stroma-actions` (who sees what, who belongs in a room, why).
- `stroma-requests` sits beside `stroma-authz` (layer 4, neither depends on the other): a new entry of the write
  path; the device-only actions come from the model through the daemon.
- `stroma-approval` (layer 4) knows only `stroma-actions` and `stroma-graph`: the daemon gives it the model's
  `approvals:` as rules, the access port, and Stroma's device (stroma-requests) as the notifier of its flows.
- `stroma-capabilities` (layer 4) knows `stroma-actions` (catalog, Executor, Gate), `stroma-store` (its tables, in a
  transaction of the graph store) and `stroma-api` (sessions: the bounded token of a call back); the daemon turns the
  manifests' approvals into rules of stroma-approval (neither knows the other).
- `stroma-mcp` (layer 4) knows `stroma-actions` (catalog, Gate, Executor, the `Agents` port), `stroma-store` (its tables, in
  a transaction of the graph store) and `stroma-api` (sessions, OpenID checks, the API called in-process); the daemon puts
  its Gate outermost and hands its agent directory to the API, the requests and the approval runner (`Agents` port).
- `stroma-channels` (layer 4) knows `stroma-actions` (catalog, Executor, Access), `stroma-store` (its tables) and
  `stroma-api` (sessions); the daemon gives it the model as the Access port and the inbox's events (an observer of the
  inbound handler of `stroma-matrix`). See `channels.md`.
- `stroma-cli` is on top: `stroma authz compare` reads the daemon's configuration.

Checked by `ci/check-deps.py` (from `cargo metadata`) on every push. A new crate adds itself to
its table.

## One write path

Every action, built-in (`space.*`, `member.*`, …) or from a capability, goes through
`stroma-actions`: catalog → input schema → kinds → Authorizer → Gate (Allow | Deny | Hold) →
executor → journal + change outbox. Capabilities (07) only add an HTTP executor, their manifests' actions in the same
catalog, a Gate around the others (enabled here or above) and the `secrets` impacts. Approval (06) is
a Gate answering Hold; a flow orchestrates, it never makes a decision.

- **Catalog**: every action is a folder `actions/<namespace>/<id>/` (`action.toml` and its input schema, see
  `actions.md`); Stroma's own (`actions/stroma/`, the socle) are embedded at build time (`stroma-actions/build.rs`) and
  registered by the crate that runs them; capabilities' come from `capability.toml` (executor `http`), received ones
  from their package (`action.create`, executor `http` or `actions`). Each has one `!command` (unique), a category
  (main, expert, internal), its dependencies; the catalog changes while Stroma runs (shared, locked). Its JSON form
  is the input schema with `title`, `description` and `x-stroma`; the `x-stroma` member gives the
  version and the `targets` (input fields naming a node, their role, the permission asked).
- **Authorizer** (`AuthzRequest { actor, action, targets, input }` → Permit | Refuse): no default, the
  daemon must choose one (the model of stroma-authz); `PermitAll` exists for tests only. Fails closed.
- **Gate** (`DelegationGate` (stroma-10) around `CapabilityGate` around `DeviceGate` around `ApprovalGate` in the daemon): Hold records the call in `held_calls` with the
  condition that releases it (who may decide, the node, the deadline, the flow) and journals it as `held`. Only
  the core settles it (`Pipeline::decide`: a person, from a verified device, holding the right, before the
  deadline; never a flow) and runs it once (`Pipeline::resume`). See `approval.md`.
- **Executor**: the built-in one runs `space.*` in one transaction (locks, checks, writes,
  outbox, journal entry `done`), retried on deadlock or concurrent commit. The HTTP executor (07) calls a
  capability, signed, with the call ID as idempotency key, then journals `done` with its output.
- **Secrets**: an action's write-only fields (`writeOnly` in its schema) are journaled as `[secret]`; such an action
  is denied rather than held (a held call keeps its input).
- **Reads** (`space.view`, `space.list`, `space.tree`, `action.list`) are actions of the same path; one that goes
  through is not journaled (`journal = false`), one refused is. **Composed actions** (executor `actions`, `composed.rs`)
  call other actions, each through the whole path for the same actor, journaled under the composed call
  (`parent_call`), at most 4 deep.
- **Journal** (`action_calls`): one row per call: `rejected`, `refused`, `denied`, `held`, `done`
  or `failed`, with reason and output. A held call moves to `done`/`failed` once run, or `denied` when
  rejected, expired or cancelled; decisions are calls of their own (`approval.decide`).

## The graph

- **Identifiers**: `slug~key`. The key (6 characters of `0-9a-z` without `i l o u`, 30 random
  bits; parsing accepts 4 to 16 so it can grow) never changes and alone resolves a node; the slug
  follows renames and former slugs keep resolving (`slug_history`). An imported node may have **aliases** (its former
  identifiers, `node_aliases`), resolved after the key and `slug~key` (`resolve_text`).
- **Several parents**: ordered; the first is the carrier. A move replaces one parent by another at
  the same position (`from` is required when there are several).
- **Ancestors table** with path counts: for every node and ancestor, the number of distinct paths.
  Adding or removing an edge writes only the difference (`P(d, child) × P(parent, a)` for every
  descendant-or-self `d` and ancestor-or-self `a`), in SQL (`stroma-store/src/ancestors.rs`) and
  in memory (`stroma-graph/src/ancestors.rs`); property tests compare both with an independent
  recomputation. "Is A above B?" is one index lookup at any depth.
- **Locks**: a write takes a transaction-level advisory lock per root above the nodes it touches
  (re-read after locking), so writes under a common root are serial and two concurrent moves cannot
  close a cycle. Appending to the outbox takes one more lock, so sequence numbers follow commit
  order and a subscriber's cursor never skips a change.
- **Kinds** (`kinds/*.yaml`): room type, hydration (`always | on_demand | never`), allowed
  children, root, `encrypted`, and what an organisation needs (oz-stroma-02, 02b: `members`, `unique`,
  `archive`, `move`, `create`, `creator`, `redact`, `capabilities`, `share`; kinds/README.md). Checked under the lock on create, add parent, move and change of
  kind (every parent and every child).
- **Archive**: a node is effectively archived when it or an ancestor is; nothing is written in an
  archived subtree except restoring the archived node.
- **Changes** (`stroma-graph/src/change.rs`, `CHANGE_FORMAT_VERSION` = 1): `node.created`,
  `node.renamed`, `node.described` (oz-stroma-02b: `space.describe`, the room's topic), `node.parent_added`, `node.parent_removed`, `node.moved` (with ancestors gained
  and lost), `node.archived`, `node.restored`, `node.kind_changed`, `node.hydration_requested`,
  `node.room_attached`, `node.capability_changed` (stroma-08: a capability enabled or disabled on a node); each with
  `v`, `at_ms`, `call_id`, `actor`. Subscribers read them with a
  cursor of their own (`ChangeFeed`: subscribe, poll, ack, rewind).
- **Preview** `{ structure, impacts[] }`: the action is executed and rolled back, so the structure
  is exact; impacts come from the `ImpactProvider` (stroma-authz: `access.gained|lost`,
  `members.invited|removed`).

## The Matrix side (stroma-matrix)

- **Transport**: transactions pushed by the homeserver are recorded in the Postgres inbox (acknowledged once
  recorded, idempotent by transaction and event ID); the client side (`MatrixApi`, `HttpMatrix`) writes as
  `@stroma` with the `as_token`. A bot transport could implement the same port.
- **Inbox worker** (daemon): events in order of arrival → `inbound.rs`: `@stroma` joins rooms it is invited to;
  a direct invite to `@stroma` is answered with the link to the person's **command center** (stroma-16); `!`
  messages there are never run, only pointed there (`dm_commands.rs` reads them: each action's `command`, `aliases`,
  `args` and `keywords` from its manifest; stroma-requests runs them in the command center); in rooms @stroma created, a person without a role who is invited or joins is
  removed (correction after the fact, `membership.rs`); a structure
  event from someone else triggers the reconciliation of that room. A command is marked processed before it runs
  (never run twice after a crash); other events are retried on transient failures.
- **Projection** (`projection/`): the `projection` subscriber of the outbox. `hydrate.rs` creates rooms (v12, by
  `@stroma`, power levels of spike stroma-00, invite-only) and attaches them (`node.room_attached`);
  `sync_node` brings a room in line (node state, name, power levels, read-only when archived, links in
  `space_links.rs`, widgets: the Tree only since stroma-16; members and moderators from the model in `membership.rs`),
  writing only what differs: replaying a change writes nothing twice. The command centers get the Tree, Actions and
  every capability's widget from Stroma's device (stroma-requests). Rooms hang under the nearest ancestor that has a space (`topology.rs`).
- **Reconciliation** (`projection/reconcile.rs`): the same comparison over every room, at start-up, every
  `graph.reconcile_interval_secs` and on any structure event from someone else; findings recorded
  (`reconcile_findings`): **fixed**, or **reported** when `@stroma` may not correct (adopted rooms).
- **Adoption** (`adopt.rs`, action `space.adopt`): an existing room or space (and the rooms below it) where
  `@stroma` was invited becomes part of the tree; it keeps its ID, members and power levels.
- **Roles** (stroma-authz, 04): the v0 power-level Authorizer and membership rule are gone; who belongs in a
  room, and who moderates it, comes from the model (`Access` port). See `authz.md`.

## Entries

All entries build a `CallRequest` with an actor they verified and call `Pipeline::call` / `Pipeline::preview`:
`/_stroma/v1` (session from an OpenID token
checked against the person's homeserver), the Tree widget (through the API), `stroma` (the CLI, through the
API), the MCP server (stroma-10: through the API in-process, as `Actor::agent_for(person, agent)`) and, since stroma-05, **requests in the command centers** (the actor checked from the person's
device by rule R3: `Actor.proof = Device { device, identity }`; the others carry `Proof::Server`). The Gate
(`DeviceGate` around `ApprovalGate`) keeps the model's `device:` actions for device-checked actors and holds the
model's `approvals:`. The daemon wires them in `wiring.rs`: `PgStore` for the store and the feed, `StaticKinds` from
`graph.kinds` (or the model's kinds), `HttpMatrix`, the model of stroma-authz (Authorizer, Access, impacts,
`role.*` executor, tuples and rooms workers), `DeviceGate` around `ApprovalGate`, the approval runner.

## Rules that hold everywhere

- **Event namespace**: `stroma_graph::ns::EVENT_NS` (`me.organyzm.stroma`) is the only place the
  prefix is written (`ci/check-ns.sh`). It is kept in 0.1 and may be renamed once before 1.0 (with a migration of the state events).
- **Federation-ready, not tested**: full Matrix IDs everywhere; a person's server is taken from
  their ID; people authenticate with an OpenID token verified against **their** homeserver; no
  server name outside the configuration; `homeserver_url` and `server_name` are independent.
  Unit tests check the absence of local assumptions; nothing tests federation itself yet.
- **Encryption-ready, not tested**: `@stroma` has no device in the rooms of spaces; nothing
  depends on reading the messages of a space's room; rooms can be encrypted per kind
  (`encrypted`); a capability reading messages (`reads: messages`) is refused by default in an
  encrypted room. Only the command room (person ↔ Stroma's device `@stroma_device`) is encrypted for Stroma
  (stroma-requests, tested on the bench: it is the core of rule R3).
- **Idempotence**: application-service transactions are replayed by the homeserver (same `txnId`,
  same events). Stroma answers 200 only once the transaction is recorded in Postgres (`appservice_txn`
  keyed by `txnId`, `appservice_event` keyed by event ID, one SQL transaction), never after a slow
  call; processing reads that inbox asynchronously.
- **Secrets** never appear in logs or `Debug` output (`config::Secret`); the accounts of capabilities are sealed in
  Postgres, never readable back, never journaled, never in a Matrix message.

## Build constraints

Dependencies are compiled without debug info (`[profile.dev.package."*"] debug = false`).
Release builds run in CI only.

## Licenses

Daemon and crates: AGPL-3.0-or-later (`LICENSE-AGPL`). TypeScript SDK, widget SDK, schemas,
protocol definitions: Apache-2.0 (`LICENSE-APACHE`). Each `Cargo.toml` and `package.json`
states its license.
