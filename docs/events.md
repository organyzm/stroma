# Matrix events

Stroma writes as `@stroma` (the application-service account, no device). Event types are built from one
constant, `EVENT_NS` (`me.organyzm.stroma` until publication, `crates/stroma-graph/src/ns.rs`).
Contents carry `v` (`STATE_FORMAT_VERSION` = 1): adding a field is compatible, renaming or removing one is not.
Schemas: `schemas/events/`.

## Stroma's state events

| Type | State key | Where | Content |
|---|---|---|---|
| `EVENT_NS.node` | `""` | every room of the tree | `{ v, id: "slug~key", key, name, kind, parents: ["slug~key"…], archived, origin: "created"\|"adopted" }` |
| `EVENT_NS.kinds` | `""` | rooms of roots created by @stroma | the active kind set (`kinds/*.yaml` as JSON) |

`archived` is the effective state (the node or an ancestor). Only an event sent by `@stroma` counts: any
`EVENT_NS.*` event from someone else is ignored (and reconciled away in rooms @stroma created).

## Rooms created by @stroma

- Room version 12, created by `@stroma` (its creator: unlimited power, never listed in `users`).
- A space (`creation_content.type = m.space`) or a plain room, as the kind says (`room: space | room`).
- `join_rules: invite` (D16), whatever the visibility: `@stroma` invites the people with a role on the node or
  above, and removes them when they lose it (stroma-authz, `docs/authz.md`).
- `history_visibility: shared`, `guest_access: forbidden`; `m.room.encryption` when the kind says
  `encrypted: true` (designed for, not tested).
- Power levels (spike stroma-00): `users_default 0`, `events_default 0` (100 when archived: read-only),
  `state_default 100`, `invite 50`, `kick/ban/redact 100`, `notifications.room 100`, and level 100 for every
  structure type: `m.room.power_levels`, `m.space.child`, `m.space.parent`, `m.room.join_rules`,
  `im.vector.modular.widgets`, `m.widget`, `io.element.widgets.layout`, `m.room.name`, `m.room.topic`,
  `m.room.avatar`, `m.room.history_visibility`, `m.room.encryption`, `m.room.server_acl`,
  `m.room.tombstone`, `m.room.pinned_events`, `m.room.canonical_alias`, `m.room.guest_access`,
  `m.room.third_party_invite`, and `EVENT_NS.node`, `EVENT_NS.kinds`, `EVENT_NS.policy` (as state and as
  messages). Moderators (50) are the people who hold `moderate` in the model (owners, inherited); nobody else is
  listed.

## Links

`m.space.child` (in the parent space) and `m.space.parent` (in the child, `canonical` on the carrier's) link a room
to the **nearest ancestor that has a space**, on each path: nodes without a room are skipped, a node with several
parents shows in several spaces. A move rewrites only the links of the moved rooms; room IDs never change.
`via` is the server name of the configuration. In an adopted space, a child added by an administrator is read as
"add a parent" (through the write path, as that administrator); a parent claimed elsewhere is ignored.

## Widget

`im.vector.modular.widgets` with state key `stroma-tree` (`type: m.custom`, `name: Tree`,
`url: <api.public_url>/_stroma/v0/widgets/tree/index.html?node=<key>&…`) and an `io.element.widgets.layout` that
pins it at the top, in the rooms @stroma created and in command centers (with `stroma-actions`, the generic form,
and the capabilities' widgets, written there by Stroma's device: stroma-16). Element does not show widgets in a
space's own view (see ECARTS): the widget is reached from rooms and from the command center.

## Messages

`@stroma` reads messages only in a direct message a person opened with it (`is_direct`), and only those starting
with `!`: it never runs them (stroma-16) and answers with the link to the person's command center (`m.notice`). Nothing
in Stroma reads the messages of a space's rooms.

**Command centers and Impulse rooms** (stroma-requests, `requests.md`): Stroma's device `@stroma_device` reads every
encrypted `m.room.message` of the person the room belongs to, and their poll responses (`org.matrix.msc3381.poll.response`:
`approve|<call>`, `reject|<call>`, `form|<thread>|<value>`). Stroma sends polls (`org.matrix.msc3381.poll.start`) after a
solicitation and for a form's choices; a form's questions are in a thread (`m.thread`) of the command. Members of the content (Stroma's own, not types,
so any client shows the text `body`):

| Member | Sent by | Content |
|---|---|---|
| `EVENT_NS.request.v1` | the person | `{ id, action, input }`: a structured request (`id` makes it idempotent) |
| `EVENT_NS.vouch.v1` | an owner | `{ node, user_id, master_key, id? }`: an attestation (`member.vouch`) |
| `EVENT_NS.response.v1` | `@stroma_device` | `{ request_id, status, code?, reason?, call_id?, node?, output?, replay? }` |
| `EVENT_NS.call.v1` | `@stroma`, in the room of the space concerned | `{ v, action, user, device, status, code, call_id, via }` (never the input) |
| `EVENT_NS.approval.v1` | the person | `{ call_id, decision: approve \| reject, note? }`: a decision on a held call (`approval.decide`, `approval.md`) |
| `EVENT_NS.approval.v1` | `@stroma_device` | `{ v, kind: solicit \| remind \| notify, call_id, action, requester, node, by, state, expires_at_ms }`: asking a person to decide, or telling the outcome |

`status`: `done`, `held`, `failed` (the call was refused by the model, denied, invalid…), `refused` (rule R3),
`read`. Approvals are replies, never reactions (reactions are not encrypted).
