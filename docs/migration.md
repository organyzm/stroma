# Migration: bringing an existing graph into Stroma

A developer who already has rooms and an organisation (Organyzm first) brings them into Stroma at once, without
creating a room again nor losing an identifier: `stroma import` (oz-stroma-01). The file format is
`stroma.import.v1` (`schemas/import.v1.json`, Apache-2.0); the code is `stroma_graph::import` (the nodes) and
`stroma-daemon/src/import.rs` (everything else, in the same transactions).

## The command

```
stroma import --config <daemon.toml> --file <import.json | -> [--apply] [--as <@operator:server>]
```

Run next to the daemon (it reads the daemon's configuration: database, Stroma's account and token, model, kinds,
capabilities and the key sealing accounts), e.g. `docker compose exec -T stroma stroma import --config
/config/stroma.toml --file - < org.json`. The daemon may keep running: the import locks the roots it writes under, as
any action does, and the projection picks the changes up once committed.

- **Dry run** by default: the whole import is played in transactions that are rolled back; the JSON report says, node
  by node, whether it is new or already there (and what differs), the origin of each room, and what would be written
  (nodes, edges, aliases, roles, visibility, capabilities, accounts, command rooms). Nothing is written, not even in
  Matrix (Stroma does not join rooms in a dry run: a room it cannot read yet shows `origin: unknown: …`).
- `--apply`: **one transaction per root of the file** (a node and everything linked to it by `parents` in the
  file), then one for the people (their own accounts, their command rooms). Each transaction that wrote something is
  journaled once in `action_calls`: action `graph.import`, status `done`, actor the operator (Stroma's account,
  or `--as`), input the file's `source` and the ids of its nodes, output the counts — never a value of an account.
- Exit code 0 when the file is right (and, with `--apply`, written), 1 with the problems in the report, 2 when the
  command itself is wrong. The file is never echoed (it may hold accounts' values).

An import gives the roles of its file and nothing else: a kind's `creator:` role (given to the person who creates a
node of that kind through `space.create`) is never given to the operator who runs it.

Any problem found in the file or against the store refuses the **whole** file: an unknown or malformed identifier, a
duplicate, a cycle, a kind unknown or not allowed under its parent (or at the top level), a room for a kind that never
gets one, a root without an owner (every root keeps one), a role the model does not have, a capability that is not
loaded or an account field it does not declare, a room or an alias that already belongs to another node, a parent in
Stroma that does not exist or is archived, a room whose creator says something else than the file's `origin`.

A branch of another Stroma comes as a transfer package (`stroma.package.v1`, [transfer.md](transfer.md)): the same
command checks its signature, then imports its file by this same path.

## Replaying

Replaying a file writes nothing and journals nothing. Each node of the file is matched against Stroma by its `key`,
then its aliases (its `id` is one), then its room; a matched node is **never modified** by an import (what differs —
name, archive flag, room, parents — is only reported as `differs`: the structure changes through the `space.*`
actions, journaled). Roles, visibility, capabilities, accounts (compared once opened) and command rooms are written
only when they differ. A second file may hang new nodes under nodes of the first one by their aliases.

## Identifiers (D46)

Keys keep Stroma's alphabet (no `i l o u`); the former identifiers of the system the graph comes from become
**aliases**: the node's `id` in the file, and any `aliases`. An alias (`[A-Za-z0-9][A-Za-z0-9._:~-]{0,127}`, unique)
resolves its node everywhere a node is named, after its key and `slug~key`: `GET /nodes/{alias}` (`slug_match:
"alias"`), `/tree?root=`, `/search?root=`, `/can`, the `!tree` and `!adopt … under` commands, and the node fields of
every action (the pipeline rewrites an alias into the node's `slug~key` before the schema, the journal and the
executor see it). Aliases live in `node_aliases` (migration `0015`).

## Rooms: created or adopted (D43)

A node may bring its existing room (same ID, members, history). Its origin is decided by the room itself, read from
Matrix as Stroma's account (with `--apply`, Stroma joins the rooms it cannot read yet — it must have been invited):

- **created** when Stroma's account sent the room's `m.room.create` (or is one of the `additional_creators` of a
  room v12). Stroma holds the creator's unlimited power there: the projection rewrites the room as one it created —
  power levels (the people's levels computed from the roles, D69: moderators at 50, nobody else), join rule
  `invite`, name, links, the kind set in a root, widgets — and corrects it at every reconciliation. This is how
  Organyzm's rooms, all created by its core account `@organyzm`, become Stroma's: Stroma runs **as** that account.
- **adopted** otherwise: the room keeps its own levels, members and join rule; Stroma writes what its level allows
  and reports the rest, as with `space.adopt`.

`space.adopt` is not used: it needs a person at level 50 in the room, and in Organyzm's rooms nobody has it (oz-stroma-00).

## People

- **Roles and visibility** are written with their log, read by the OpenFGA tuples writer and the room membership
  worker: new rooms get their members invited and their moderators set.
- **Capabilities** enabled on a node publish `node.capability_changed` (the rooms below get the widget).
- **Accounts** of capabilities (a space's, inherited below it, or a person's) are sealed with the daemon's key
  (`[capabilities] secrets_key_file`) before they are written; only their field names are readable.
- **Command rooms** (D68): rooms where a person talks to Stroma — for Organyzm, the account rooms its core account
  made for each person. Since stroma-16 nothing runs there: a command written there is answered with the link to the
  person's command center (the encrypted room with Stroma's device).
- The one-time import of v0 power levels (stroma-authz) is marked done by any import with nodes, so that a daemon
  started after the import never turns everyone in an imported room into a member.

## Running Stroma as an existing account

Stroma's account (`[matrix] sender_localpart`) may be an existing account, as Organyzm's core account `@organyzm` is a
MAS account in production: create the registration (`stroma register --sender-localpart organyzm --user-prefix
organyzm_`) once the account exists — the namespace is exclusive, so the account must exist first — and give Stroma's
device its own localpart in that namespace (`[requests] device_localpart = "organyzm_device"`). At the cut-over the
account's MAS sessions are revoked; it is neither deactivated nor locked (the application service acts as it, D70).

The crypto store of Stroma's device belongs to one account (the file `user_id` next to it): if the sender or the
device's localpart changes on an installation that already ran, the daemon says so once at start-up — "the crypto
store … belongs to …, this configuration runs Stroma's device as …" — and the device stays off (the command centers answer nothing; the log says why)
until the store is moved away or `[requests] store_path` points to an empty directory.

## For Organyzm (oz-stroma-08)

The migration tool (`tools/stroma-migration plan`) reads Organyzm's rooms and writes one `stroma.import.v1` file: one
node per space (organisation, general, team, private; account rooms → `command_rooms`), the node's room its
discussion (D44), parents, names, archive flags, visibility, roles (owner/admin, members, guests), capabilities beyond
the kind's defaults, instances and their keys as accounts, Organyzm's identifiers as ids. `apply` is `stroma import
--apply`; `compare` follows (each person's answers by the old model against `stroma can`).

## Example

`examples/import/acme.json`: an organisation (Alice owner) with a team (Bob member) and a folder, no room yet
(the organisation and the team get theirs from the projection, their kinds ask for one).

```
stroma import --config /config/stroma.toml --file examples/import/acme.json            # the report
stroma import --config /config/stroma.toml --file examples/import/acme.json --apply    # written
stroma import --config /config/stroma.toml --file examples/import/acme.json --apply    # nothing more
```
