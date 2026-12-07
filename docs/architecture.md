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

Today every crate exists but is empty except `stroma-graph/src/ns.rs`, `stroma-matrix/src/transport/appservice.rs`
(transactions received, acknowledged once recorded, idempotent), `stroma-daemon` (configuration, structured logs,
`GET /healthz`, `GET /readyz`, the Postgres inbox `inbox.rs`) and `stroma-cli` (`stroma register`). Crates marked with a number are created by
that chantier, not before.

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
