# schemas

Public, versioned interfaces. License: **Apache-2.0** (see `LICENSE-APACHE` at the root), so
clients and capabilities can use them under any license.

- `actions/`: the input of every built-in action, one JSON Schema (draft 2020-12) per action,
  named after it (`space.move.json`). The `x-stroma` member describes the action for the catalog:
  `version`, `mutates`, and `targets` (which input fields name a node, the role of that node in
  the call, and the permission the Authorizer is asked for on it). Capabilities (stroma-07) declare
  their actions the same way.
- State events (`<EVENT_NS>.node`, `<EVENT_NS>.kinds`) and the HTTP API (`/_stroma/v0`): added
  with the Matrix projection and the API (stroma-03, parts C-D).

The change format published in the outbox is versioned in `crates/stroma-graph/src/change.rs`
(`CHANGE_FORMAT_VERSION`), see `docs/architecture.md`.

The event namespace is `me.organyzm.stroma` for now (one constant, `EVENT_NS`, renamed before
publication).
