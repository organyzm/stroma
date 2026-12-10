# Transfer: moving a branch to another Stroma

A branch — a node and everything below it; an organisation is only the highest branch — moves from one Stroma (one
Matrix server) to another: to a dedicated server, a region, one's own server, or back. Matrix does not move a room (in a
room v12 the creator keeps its power), so the destination **creates new rooms**, each naming the old one as its
**predecessor**, and the source puts a **tombstone** in each old room pointing to the new one: clients link the two
histories, and the old rooms stay readable, read-only. Stroma's part is the graph, the rights, the capabilities and the
journal; the people keep their accounts (on any server: identifiers are full Matrix IDs everywhere).

The commands run next to each daemon, like `stroma import` ([migration.md](migration.md)): they read the daemon's
configuration (database, Stroma's account, model, capabilities, transfer key).

## The steps

| Where | Command | What it does |
| --- | --- | --- |
| both | `stroma transfer keygen --out <file>` | a transfer key (Ed25519 seed, readable by its owner only); prints its public key |
| source | `stroma export --node <ref> --as <@owner> --out <package.json>` | the signed package; the branch **frozen** |
| destination | `stroma import --file <package.json> --trust <source key> [--under <ref>] [--apply]` | checked, then imported by the import path |
| destination | `stroma transfer receipt --package <id> --out <receipt.json>` | the new rooms, signed (once the projection created them) |
| source | `stroma transfer close --receipt <receipt.json> --trust <destination key>` | a tombstone in each old room |
| source | `stroma transfer rollback --package <id>` | before the close, or within the retention after it |
| source | `stroma transfer purge --package <id> [--now]` | after the retention (or now): the branch's accounts and capabilities erased |
| both | `stroma transfer list`, `stroma transfer history --package <id>` | the transfers recorded; the source's journal of an imported one |

All take `--config <daemon.toml>` (or `STROMA_CONFIG`). Each prints JSON; exit code 0 when done, 1 when refused (with
`refused`: why), 2 when the command itself is wrong. Every step that writes is journaled in `action_calls`
(`graph.transfer.export`, `.import`, `.close`, `.rollback`, `.purge`) as the owner who asked (export, close,
rollback, purge) or the operator (import).

## Export

`stroma export --node <ref> --as <@owner:server>` is refused unless that person is an **owner** of the node (given there
or above it). The package `stroma.package.v1` holds:

- `import`: the branch as a [`stroma.import.v1`](../schemas/import.v1.json) file — each node with its **key** (kept at
  the destination), slug, name, kind, parents inside the branch, archive flag, former identifiers (aliases),
  visibility, roles, capabilities and their settings, and `predecessor`: the room it has here. The roles that hold on
  the branch's root **from above it** are brought onto the root (each person's strongest), and the root's effective
  visibility is written on it: once the branch has no parent, everyone keeps the same rights.
- `history`: the journal of the branch (calls whose input or changes name one of its nodes): action, actor, status,
  time — never an input or an output.
- `secrets`: the capabilities' accounts of its spaces, **by their field names only** (`mode: redeposit`): their owners
  set them again at the destination. A value never leaves the source.
- `capability_data`: the data of the capabilities that carry their own (`transfer = true` in their manifest, below).
- `source` (server name, Stroma's account), `root`, `by`, `frozen`, `id`, and `signature`: Ed25519 over the
  canonical form of the rest (keys sorted, no space) with the source's key (`{"alg": "ed25519", "key", "value"}`, hex).

By default the export is the **last synchronisation**: the branch is frozen — its root archived (its rooms become
read-only: `events_default` 100), and restoring it is refused (`transferred`) while the transfer holds. A preparatory
copy, while the branch lives, is `--no-freeze`; a later frozen export of the same branch is the last one (replaying a
package at the destination writes only what is new).

## Import

`stroma import --file <package.json>` recognises a package by its `format`. The signature is checked against the keys
trusted here (`[transfer] trusted_keys` and `--trust`, comma-separated): a package changed after it was signed, or
signed by a key not trusted, is refused and nothing is written. Then its `import` file goes through the **same path as
an import file** (dry run by default, `--apply` to write, one transaction per root, replayed without writing; see
[migration.md](migration.md)): same keys, the former identifiers as aliases. `--under <ref>` hangs the branch's root
under a node of this Stroma (a kind that cannot be at the top level needs it).

Each node that had a room at the source is asked a new one: the projection creates it with
`creation_content.predecessor = {room_id: <old room>}`, and invites the people from their roles (over federation for
people of other servers). With `--apply`, the transfer is recorded (`transfers`, direction `in`) with the source's
journal (`transfer_history`, `stroma transfer history`), and each capability that carries its data gets it (once: a
replayed package does not call them again). The
accounts listed in `redeposit` are set again by their owners (`capability.enable` with `account`, or the capability's
own connection).

## Receipt, close, rollback, purge

- **Receipt** (destination): refused while a node that had a room has no new one yet; then `stroma.receipt.v1`
  (`package`, `server_name`, `root`, `rooms`: node key → new room), signed with the destination's key.
- **Close** (source), with the receipt and the destination's key trusted: `m.room.tombstone` in each old room
  (`replacement_room`: the new one, `body`: where it moved). Only a frozen export is closed. The branch stays archived.
- **Rollback** (source): before the close, or within `[transfer] retention_days` (default 30) after it. The root's
  archive flag goes back to what it was before the export, and the tombstones are lifted (an empty
  `m.room.tombstone`). The copy at the destination is not touched: archive it there.
- **Purge** (source): only a closed transfer, after the retention (`--now` to purge before it, journaled as such). The
  branch's capability accounts and installations are erased here. Its rooms and roles stay, so that its history stays
  readable behind the tombstones; erasing the rooms' history is the homeserver's (its admin API).

## Capabilities that carry their data

A capability declares `transfer = true` in its manifest. At the export, for each installation enabled in the branch,
Stroma calls `POST <url>/transfer/export` (signed like its actions) with `{package, node, instance, source}`; the answer's
`data` (or the whole answer) goes into the package. At the import, `POST <url>/transfer/import` with `{package, node,
instance, source, data}`. An export fails when a capability cannot give its data; at the import, a capability not
loaded or failing is reported (exit 1) once the graph is written.

## Configuration

```toml
[transfer]
signing_key_file = "/run/secrets/stroma_transfer_key"   # or signing_key, or STROMA_TRANSFER_SIGNING_KEY
trusted_keys = []                                       # public keys (hex) of the Stroma trusted here
retention_days = 30
```

The key's seed is 64 hexadecimal characters (`stroma transfer keygen`, or `openssl rand -hex 32`); `stroma transfer key`
prints the public key to give the other side. Without a key, a Stroma imports (with `--trust`) but neither exports nor
signs receipts.

## Not yet

- Each side is driven by its operator for its owner (`--as`): a transfer asked from the owner's device and agreed by the
  destination's server is the next step (a request through the write path).
- The accounts travel by field names only (to set again); sealing them for the destination's key is a later option.
- A node of several parents keeps only its parents inside the branch (`parents_dropped` in the export's report).
- Nodes linked to another Stroma (a parent kept on the source while its child moves) are not part of a transfer:
  link them instead ([remote.md](remote.md)).
