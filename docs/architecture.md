# Architecture

Stroma is a Matrix **application service** (account `@stroma`, exclusive namespace `@stroma` and `@stroma_*`, no room or alias namespace).
**Postgres is the source of truth**; Matrix is a projection of it, corrected by reconciliation.

## Layout

```
crates/
  stroma-graph/    pure domain: ns.rs (EVENT_NS), ids.rs, actor.rs, node.rs, kinds.rs,
                   change.rs, ancestors.rs, preview.rs, rules/{cycles,kinds,archive}.rs,
                   actions.rs (space.* actions + built-in executor), ports/{store,impacts,kinds}.rs
  stroma-store/    Postgres: migrations 0001_nodes 0002_edges 0003_ancestors 0004_slug_history
                   0005_kindsets 0006_outbox; pg_store.rs, ancestors.rs,
                   locks.rs (advisory lock per root), outbox.rs (cursor per subscriber)
  stroma-actions/  catalog.rs, descriptor.rs, pipeline.rs, executor.rs (builtin),
                   journal.rs, ports/{authorizer,gate}.rs
  stroma-matrix/   transport/{mod,appservice}.rs (+ bot.rs later), events.rs,
                   projection/{hydrate,space_links,membership,reconcile}.rs, adopt.rs,
                   dm_commands.rs, pl_authorizer.rs
  stroma-api/      routes/{nodes,tree,actions,preview,kinds}.rs, auth/openid.rs, openapi.rs
  stroma-daemon/   main.rs, config.rs, wiring.rs (chooses implementations), workers.rs, health.rs
  stroma-cli/      the `stroma` command
  stroma-authz/ (04)  stroma-requests/ (05)  stroma-approval/ (06)
  stroma-capabilities/ (07)  stroma-mcp/ (10)
kinds/           simple.yaml, organyzm.yaml
schemas/         state events, actions, API (Apache-2.0)
widgets/tree/    "Tree" widget          widgets/sdk/ (08)    sdk/ (09)
deploy/          daemon configuration, registration example
bench/           end-to-end series (run on the VPS)
docs/            architecture.md, events.md, api.md, ECARTS.md, adr/
models/ (04)     examples/capabilities/ (07)
ci/              checks run by the CI (dependency direction, event namespace, npm packages)
```

Done so far: `stroma-graph`, `stroma-store` and `stroma-actions` (the tree, its Postgres store and
the single write path), `stroma-matrix/src/transport/appservice.rs` (transactions received,
acknowledged once recorded, idempotent), `stroma-daemon` (configuration, structured logs,
`GET /healthz`, `GET /readyz`, the Postgres inbox `inbox.rs`) and `stroma-cli` (`stroma register`).
`stroma-api` is still empty. Crates marked with a number are created by that chantier, not before.

## Dependency direction

```
stroma-graph  <-  stroma-store  <-  stroma-actions  <-  (stroma-matrix, stroma-api, stroma-authz, …)  <-  stroma-daemon
```

- `stroma-graph` depends on **no** other `stroma-*` crate: pure domain, no I/O.
- `stroma-store` depends only on `stroma-graph` (it implements the graph's store port).
- A crate never depends on a crate of a higher layer. `stroma-daemon` is the only place that
  chooses implementations (`wiring.rs`).

Checked by `ci/check-deps.py` (from `cargo metadata`) on every push. A new crate adds itself to
its table.

## One write path

Every action, built-in (`space.*`, `member.*`, …) or from a capability, goes through
`stroma-actions`: catalog → input schema → kinds → Authorizer → Gate (Allow | Deny | Hold) →
executor → journal + change outbox. Capabilities (07) only add an HTTP executor. Approval (06) is
a Gate answering Hold; a flow orchestrates, it never makes a decision.

- **Catalog**: one JSON Schema per action in `schemas/actions/`; its `x-stroma` member gives the
  version and the `targets` (input fields naming a node, their role, the permission asked).
- **Authorizer** (`AuthzRequest { actor, action, targets }` → Permit | Refuse): no default, the
  daemon must choose one; `PermitAll` exists for tests only. Fails closed.
- **Gate** (`OpenGate` in v0): Hold journals the call as `held` with its input.
- **Executor**: the built-in one runs `space.*` in one transaction (locks, checks, writes,
  outbox, journal entry `done`), retried on deadlock or concurrent commit.
- **Journal** (`action_calls`): one row per call: `rejected`, `refused`, `denied`, `held`, `done`
  or `failed`, with reason and output.

## The graph

- **Identifiers**: `slug~key`. The key (6 characters of `0-9a-z` without `i l o u`, 30 random
  bits; parsing accepts 4 to 16 so it can grow) never changes and alone resolves a node; the slug
  follows renames and former slugs keep resolving (`slug_history`).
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
  children, root, `encrypted`. Checked under the lock on create, add parent, move and change of
  kind (every parent and every child).
- **Archive**: a node is effectively archived when it or an ancestor is; nothing is written in an
  archived subtree except restoring the archived node.
- **Changes** (`stroma-graph/src/change.rs`, `CHANGE_FORMAT_VERSION` = 1): `node.created`,
  `node.renamed`, `node.parent_added`, `node.parent_removed`, `node.moved` (with ancestors gained
  and lost), `node.archived`, `node.restored`, `node.kind_changed`, `node.hydration_requested`,
  `node.room_attached`; each with `v`, `at_ms`, `call_id`, `actor`. Subscribers read them with a
  cursor of their own (`ChangeFeed`: subscribe, poll, ack, rewind).
- **Preview** `{ structure, impacts[] }`: the action is executed and rolled back, so the structure
  is exact; impacts come from the `ImpactProvider` (none in v0).

## Rules that hold everywhere

- **Event namespace**: `stroma_graph::ns::EVENT_NS` (`me.organyzm.stroma`) is the only place the
  prefix is written (`ci/check-ns.sh`). It will be renamed before publication.
- **Federation-ready, not tested**: full Matrix IDs everywhere; a person's server is taken from
  their ID; people authenticate with an OpenID token verified against **their** homeserver; no
  server name outside the configuration; `homeserver_url` and `server_name` are independent.
  Unit tests check the absence of local assumptions; nothing tests federation itself yet.
- **Encryption-ready, not tested**: `@stroma` has no device in the rooms of spaces; nothing
  depends on reading the messages of a space's room; rooms can be encrypted per kind
  (`encrypted`); a capability reading messages (`reads: messages`) is refused by default in an
  encrypted room. Only the command room (person ↔ Stroma) is encrypted for Stroma.
- **Idempotence**: application-service transactions are replayed by the homeserver (same `txnId`,
  same events). Stroma answers 200 only once the transaction is recorded in Postgres (`appservice_txn`
  keyed by `txnId`, `appservice_event` keyed by event ID, one SQL transaction), never after a slow
  call; processing reads that inbox asynchronously.
- **Secrets** never appear in logs or `Debug` output (`config::Secret`).

## Build constraints

Dependencies are compiled without debug info (`[profile.dev.package."*"] debug = false`).
Release builds run in CI only.

## Licenses

Daemon and crates: AGPL-3.0-or-later (`LICENSE-AGPL`). TypeScript SDK, widget SDK, schemas,
protocol definitions: Apache-2.0 (`LICENSE-APACHE`). Each `Cargo.toml` and `package.json`
states its license.
