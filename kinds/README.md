# kinds

Kind sets: the vocabulary of spaces (organisation, project, task…) and which kind may sit under
which. License: Apache-2.0.

- `simple.yaml`: spaces and items.
- `organyzm.yaml`: Organyzm's kinds (organisation, General, team, folder, project, deliverable, task).

```yaml
name: my-set            # kind set name
version: 1              # bump when you change it
kinds:
  project:
    label: Project      # optional display name
    room: space         # space | room: the Matrix room type once hydrated
    hydrate: always     # always | on_demand | never: when the node gets its room
    root: false         # may be at the top level (at least one kind must)
    children: [task]    # kinds allowed directly below; "*" allows any
    encrypted: false    # encrypted room; default true for room: room, false for spaces
    members: here       # inherited (default): everyone whose role holds there is invited;
                        # here: only the roles given on this node; the others enter with space.join
    unique: true        # at most one node of this kind directly under a parent (default false)
    archive: false      # never archived (default true)
    move: false         # never moved, given or losing a parent (default true)
    create: manage      # the permission asked on the parent to create one (default: the model's)
```

Rules enforced by `stroma-graph` on every write: a node is created only under a parent whose kind
lists it in `children` (or at the top level if `root: true`); adding a parent or moving checks the
new parent; changing a node's kind checks every parent and every existing child; `space.hydrate`
is refused for `hydrate: never`; `unique`, `archive: false` and `move: false` are checked on create, move, add
or remove a parent, change of kind and archive (codes `unique_kind`, `kind_fixed`). `create` is checked by the
Authorizer (stroma-authz) on the parent of `space.create` and `space.adopt`.

`encrypted` is designed for and not tested yet. The tree itself lives in state events, which are
never encrypted, so it works in encrypted rooms too. The shipped sets keep rooms unencrypted in v0.
