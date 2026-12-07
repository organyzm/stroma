# Deviations from the brief (ECARTS)

The brief received on 2026-12-04 ("Stroma: a core for third parties", README v5) was challenged
before any code. Each line: what changed, why, and where it is decided.

## Plan-level (2026-12-07, before stroma-01)

1. **No masquerading.** An application service only acts for accounts in its exclusive namespace;
   it cannot act as `@alice`. A `@stroma` account creates and administers rooms and is a member
   (room v12 gives the creator unlimited power: it must be `@stroma`). "Zero bot" becomes a
   **discreet bot**: hidden by the Organyzm app, visible in Element.
2. **Element cannot sign a Stroma action with its device key.** v1 requests are encrypted messages
   in a **command room** (person ↔ Stroma), checked by rule R3; device signatures come later with a
   Stroma client. Stroma must be a recipient of the command ("without decrypting" was wrong).
3. **Privacy.** `@stroma` has no device in the rooms of spaces, so it never receives their keys.
   Only the command room is encrypted for it.
4. **No Synapse module in v0.** Correctness relies on power levels (only `@stroma` writes
   structure); a module is an option (stroma-gardien).
5. **Structure.** Stroma's own state events, written by `@stroma`; `m.space.child` copied for
   display in Element (several parents, nodes without rooms).
6. **Kinds** are the developer's vocabulary, not a fixed hierarchy.
7. **One source of truth: Postgres** (graph, roles, ancestors table). OpenFGA is optional and
   evaluates the model on flattened ancestor tuples; in-memory caches are derived.
8. **No batch token**: transactions are made idempotent (`txnId`).
9. **Added**: human approval, stable `slug~key` IDs, move preview, archive, visibility, per-user
   secrets and accounts, call log per space, several instances, `space.list`, identity
   `tofu | verified`, Organyzm as first client, publication.
10. **Order**: trust (requests) before capabilities; flows out of v0.
11. **Namespace**: `me.organyzm.stroma.*` in one constant (`EVENT_NS`), not `org.stroma.*`.
12. **Machine**: no Docker locally, bounded builds; bench on the VPS.

## Repository-level (stroma-01)

- **Capabilities are HTTP services**, declared by a manifest and called by Stroma's HTTP executor;
  `@stroma/sdk` helps serve them in TypeScript. The brief loaded TypeScript files into Stroma.
- **HTTP API is `/_stroma/v0`** (versioned from the first route), not `/_stroma/v1`.
- **Daemon configuration is TOML** (`deploy/stroma.example.toml`), not `stroma.config.ts`.
- **`stroma-store` depends on `stroma-graph`** (it implements the graph's store port); the rule
  "graph and store depend on no other stroma crate" is read as: graph depends on none, store only on
  graph. Checked by `ci/check-deps.py`.
- **No `stroma-core`**: the core is split into graph, store and actions.
- **Federation and encrypted rooms**: designed for, not tested (decision of 2026-12-07).

## Bench-level (stroma-02)

- **Stroma sees only the rooms it is invited to.** The registration has no room namespace, so a room
  created in Element reaches Stroma once `@stroma` is invited (the invite is the first event Stroma
  receives). The criterion "create a room in Element → transaction received" is played as "create a
  room and invite `@stroma`".
- **The inbox tables live in the daemon for now** (`stroma-daemon/src/inbox.rs`, created at startup
  with `IF NOT EXISTS`), not in `stroma-store` migrations, so that stroma-02 and stroma-03 do not
  edit the same crate; stroma-03 C moves them into a migration.
- **No web console on the bench yet**: reset and journal are commands (`bench/reset.sh`,
  `bench/journal.sh`).
