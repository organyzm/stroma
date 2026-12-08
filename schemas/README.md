# schemas

Public, versioned interfaces. License: **Apache-2.0** (see `LICENSE-APACHE` at the root), so
clients and capabilities can use them under any license.

- `actions/`: the input of every built-in action, one JSON Schema (draft 2020-12) per action,
  named after it (`space.move.json`). The `x-stroma` member describes the action for the catalog:
  `version`, `mutates`, and `targets` (which input fields name a node, the role of that node in
  the call, and the permission the Authorizer is asked for on it). Capabilities (stroma-07) declare
  their actions the same way.
- `events/`: Stroma's state events, `<EVENT_NS>.node` and `<EVENT_NS>.kinds` (see `docs/events.md`).
- `flows/`: the flow format, `flow.v1.schema.json` (`stroma.flow.v1`, stroma-06): what happens while a call waits
  for an approval (ask, wait, remind, notify, expire, cancel); never a decision. The default approval flow is
  `models/flows/approval.yaml` (see `docs/approval.md`).
- `import.v1.json`: the file `stroma import` reads (`stroma.import.v1`, oz-stroma-01): an existing graph with its rooms,
  former identifiers, roles, capabilities, accounts and command rooms (see `docs/migration.md`).
- The HTTP API (`/_stroma/v0`) is described by `GET /_stroma/v0/openapi.json` and `docs/api.md`.

The change format published in the outbox is versioned in `crates/stroma-graph/src/change.rs`
(`CHANGE_FORMAT_VERSION`), see `docs/architecture.md`.

The event namespace is `me.organyzm.stroma` for now (one constant, `EVENT_NS`, renamed before
publication).
