# schemas

Public, versioned interfaces. License: **Apache-2.0** (see `LICENSE-APACHE` at the root), so
clients and capabilities can use them under any license.

- The actions moved to `actions/stroma/<id>/` (stroma-15): one folder per action, its `action.toml` (what it is,
  its command, category, targets…) and `input.schema.json` (its input, JSON Schema draft 2020-12). See
  `docs/actions.md`. The catalog's JSON form (`GET /_stroma/v1/actions`) still carries `x-stroma`.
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
