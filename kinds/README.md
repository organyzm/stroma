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
    creator: owner      # a role of the model given there to who creates one, when she holds none given there
                        # (default: none; the roots' creators are their owners anyway)
    redact: 50          # level to redact others' messages in its room (default 100: nobody; 50: its moderators)
    capabilities: [mail] # enabled on a node of this kind when it is created or takes this kind (default instance,
                        # no account: capability.enable or account.set gives one); a node's own row wins
    share: false        # never shared (default true): on it and below, no role for anyone else, no invitation,
                        # no entry, visibility stays private (a person's own space)
    share_below: true   # with share: false, the node alone is never shared; the spaces below it may be (default false)
    from_parents: true  # the roles of scope: here held on any parent hold on it too, and so on down through nodes of
                        # such kinds (default false): an action worked on by the people of each space it belongs to
    link: contribute    # the permission asked on a node of this kind to give it a parent or take one away
                        # (space.add_parent, space.remove_parent; default: the model's)
    inherit: false      # a barrier (default true): nothing held above it holds on it or below it (roles, rights,
                        # visibility); it keeps an owner like a root, its people are not members of the roots above
    one_per_person: true # at most one node of this kind per person (who holds owner on it) under a parent (default false)
```

A person's own space in each organisation, and private spaces between a few people below it:

```yaml
    organization: {room: space, hydrate: always, root: true, children: [team, myspace]}
    myspace: {room: space, hydrate: always, children: [private, task], inherit: false, one_per_person: true,
              share: false, share_below: true, move: false}
    private: {room: space, hydrate: always, children: [task], inherit: false}
```

Rules enforced by `stroma-graph` on every write: a node is created only under a parent whose kind
lists it in `children` (or at the top level if `root: true`); adding a parent or moving checks the
new parent; changing a node's kind checks every parent and every existing child; `space.hydrate`
is refused for `hydrate: never`; `unique`, `archive: false` and `move: false` are checked on create, move, add
or remove a parent, change of kind and archive (codes `unique_kind`, `kind_fixed`). `create` is checked by the
Authorizer (stroma-authz) on the parent of `space.create` and `space.adopt`; `creator` is given by stroma-authz
(subscriber `owners`, journaled in `authz_log` with the call) once the node exists.

`redact` is the `redact` of the power levels of the rooms Stroma creates (reconciled when the kind changes).
`capabilities` are enabled by the subscriber `kind-capabilities` of stroma-capabilities (journaled as
`capability.enable` (formerly `action.enable`) of the creator, output `by_kind`; caught up before each capability call), never over a row the node
already has, and only for capabilities the daemon is configured with. `share: false` is checked by the Authorizer
(`role.grant` to someone else, `member.invite`, `member.join`, `space.set_visibility` other than private, on the node
or below it; on the node only with `share_below`). `from_parents` is evaluated by stroma-authz (Postgres and OpenFGA:
`node:N#shared_by@node:P` for each parent `P` of such a node, docs/authz.md); `link` by its Authorizer, like `create`. A node of a kind `share: false` placed under a space that is already open stays as open as that space
(visibility is inherited), unless its kind is also `inherit: false`: a barrier takes nothing from above, visibility
included, so a person's own space may sit under her organisation (docs/authz.md, Barriers). `inherit` is evaluated by
stroma-authz (Postgres, OpenFGA tuples, rooms, the tree one reads; the store keeps a barrier's last owner);
`one_per_person` by its Authorizer (`space.create`, `space.adopt`, `space.move`, `space.add_parent`).

`encrypted` is designed for and not tested yet. The tree itself lives in state events, which are
never encrypted, so it works in encrypted rooms too. The shipped sets keep rooms unencrypted in v0.
