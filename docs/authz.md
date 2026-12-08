# Authorization (stroma-authz)

The developer writes a **model** in YAML; Stroma derives from it the rights of every action, inherited
down the graph, and two outputs: **OpenFGA tuples** and the **membership of Matrix rooms**.

## The model

`models/default.yaml` is `stroma/default`: roles `owner` ⊃ `member` ⊃ `guest`, permissions (`view`,
`contribute`, `manage`, `grant`, `moderate`, `approve`, `delegate`), visibility, and the permission each
action asks on each node it names. A model of your own:

```yaml
name: acme/model
version: 1
extends: stroma/default
roles:
  reviewer: {includes: [guest]}
  owner: {includes: [reviewer]}     # owner must include every role
permissions:
  review: [reviewer]
  grant: [member]                   # members may give roles (only those they hold)
actions:
  github.merge: {node: review}
kinds: {...}                        # optional: the graph's kinds come from the model
openfga_types: [...]                # optional: raw OpenFGA type definitions, added as is
```

A model only **adds** to what it extends. The daemon reads it from `[authz] model` (`stroma/default` or a
path); `stroma authz model --file <model.yaml>` prints the compiled OpenFGA model. Tests of a model:
`models/default.tests.yaml` (a tree, roles, visibility, expected answers), run over Postgres facts and in
OpenFGA by the CI (the equivalent of `fga model test`).

**Rules no model changes** (decision 4): every root always has an owner (the last owner of a root cannot be
removed, not even by herself; leaving its rooms removes no role); nobody grants a role they do not hold there;
a delegation never exceeds the rights of who delegates (`Model::delegation_allowed`); an agent never approves;
every request is journaled (`action_calls`).

**Device-only actions** (`device:` in the model, additive like the rest; `prefix.*` patterns): they run only for
an actor checked from a device (an encrypted request, rule R3, `requests.md`); the Gate denies them to callers the
homeserver alone vouches for. The Authorizer does not look at the proof. `stroma/default`: `[member.vouch]`.

**Entries** (`joins:`, oz-stroma-02; none in `stroma/default`): roles a person may take by themselves with
`member.join {node, role}` on a space they see by its **visibility** (`internal`, default: the members of its root;
`public`: everyone):

```yaml
joins:
  guest: {mode: open, visibility: public}     # taken at once
  member: {mode: request}                     # waits for someone who holds `by` (default grant)
```

A request is a proposal (`Propose`): it waits (the Gate's rule if the model has one, else the default flow) and,
once approved, runs with the approver's authority; the role goes to the person who asked. Never the owner role, never
on a private space, never for an agent; taking a role one already holds (or a lower one) changes nothing.

**Who owns a root**: the person who creates it (or adopts it, or moves a node to the top level) becomes its
owner when it has none (outbox subscriber `owners`, also run before each decision).

## Evaluation

- A role given on a node holds on it and everything below; a role holds the roles it includes.
- **Scope of a role** (`roles.<r>.scope: below | here`, default `below`, oz-stroma-02): a role of `scope: here`
  holds on the node it is given on only (a member of a team is not a member of its projects). A model may narrow
  a role it extends; the owner always holds below (every node keeps an owner). In OpenFGA such a role has no
  `from ancestor` branch (`member: member_here or owner`); a refusal says so (`member on Web (1 level above), which
  holds there only, not below`). Tests: `models/scoped.tests.yaml`, same harness as `default.tests.yaml`.
- A permission holds when one of its roles does; `view` is also opened by **visibility**: `public` (every
  signed-in person), `internal` (the **members of the root**: anyone with a role somewhere in that root's
  tree, from any homeserver; never "accounts of our server"), `private` (default). A node is as open as the
  most open of itself and its ancestors.
- **Postgres is the source of truth** (D7): `role_grants`, `node_visibility` (migration `0010_authz`) and
  the ancestors table. **OpenFGA evaluates** the compiled model over flattened ancestor tuples
  (`<role>_here from ancestor`: one lookup at any depth, graphe.md G2) when the tuples writer has seen every
  change; otherwise (and without OpenFGA) the same rules are evaluated on Postgres, which also gives the
  reason (`member on Web (3 levels above)`). Decisions are cached in memory and dropped at every write.
- Reading the tree (`/tree`, `/nodes`, `!tree`, the widget) shows only what the person may `view` (D25
  closed); `GET /_stroma/v0/can` and `stroma can <user> <permission> <node>` explain a decision.

## Tuples

| Tuple | When |
|---|---|
| `node:N#ancestor@node:A` | every ancestor `A` of `N`, at any depth |
| `node:N#<role>_here@user:U` | a role given on `N` |
| `node:R#insider@user:U` | `R` a root, `U` has a role in its tree |
| `node:N#public@user:*` | `N` is (effectively) public |
| `node:N#internal_in@node:R` | `N` is (effectively) internal, `R` one of its roots |

User IDs are percent-encoded (`user:%40bob%3Aacme.example`): OpenFGA IDs cannot hold `@` or `:`.

The **tuples writer** (outbox subscriber and log reader `tuples`) recomputes the tuples of the nodes a change
touches and writes only the difference with the mirror `authz_tuples`, by batches of 100; if a batch fails,
its cursors do not move and the whole step is taken again (`on_duplicate`/`on_missing: ignore`).

**Rebuild and comparison**: `stroma authz compare --config <daemon.toml> [--fix]` recomputes every tuple from
Postgres and compares with OpenFGA (exit 0 when nothing differs); the daemon does it every night at
`[authz] compare_hour_utc` (UTC, `compare_fix` writes the difference); the last report is in
`authz_meta.last_compare`.

## Rooms

Rooms @stroma created stay `invite` (D16), whatever the visibility (it only opens *viewing* in Stroma). The
people with a role on the node or above it belong in its room; those holding `moderate` (owners) get level
50. The room worker (log reader and outbox subscriber `rooms`) acts for the **people concerned** only: a role
given or removed (that person, in the rooms of the node and below), a move or a parent added or removed (the
people with a role on the ancestors gained or lost, in the moved rooms). New rooms get their audience from the
projection. Nobody is invited to an archived room. Adopted rooms keep their members.

**Members of a kind** (`members: inherited | here` in the kind set, default `inherited`, oz-stroma-02): with
`here`, Stroma invites to the room of a node only the people with a role given **on that node**; the others whose
role holds there (an owner of the organisation, above) are not invited (no 200 invitations for an owner of a root
of 200 rooms) but **belong**: they keep their level (moderators), are never removed, and enter **on demand** with
`space.join {node}` (the app's "Open" button): Stroma invites them. `space.join` is refused to anyone without a
role that holds there (visibility alone lets one see, not enter), for a node without a room (`space.hydrate`
first), an archived one or an adopted room (its admins invite).

**Correction after the fact** (what power levels cannot block, spike stroma-00): a moderator may invite anyone
(`invite` 50, D23); a person without a role invited to, or joining, a room @stroma created is removed with the
reason. Leaving a room never removes a role.

**One-time import** of the v0 power levels (graphs made before stroma-authz): in each room of the tree, a
joined person at level 50 or more (or a creator) becomes owner there, any other joined person member, unless a
role from above covers it; `authz_meta.v0_import` keeps it from running twice.

## Federation and encryption: designed for, not tested

Roles and invitations take full Matrix IDs of any homeserver (tests check that nothing assumes a local
server); `internal` is about the root's members, never about servers. Nothing reads the messages of a
space's room.
