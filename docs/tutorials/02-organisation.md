# Tutorial 2: create the organisation

Lea builds Acme's tree with the command line of [tutorial 1](01-install.md) (the `as` function runs `stroma` as one
person). Every command is an action that goes through Stroma's single write path: checked against the model, journaled,
then projected onto Matrix as spaces.

```text
Acme Studio                 organization   internal
└── Clients                 folder
    └── Dupont Bakery       project
        └── Website redesign  project
            └── Homepage      deliverable
                └── Write copy  task
```

The kinds come from the `organyzm` set chosen in `stroma.toml` (`as lea kinds` lists them, with the children each
accepts). Your own vocabulary is a YAML file ([kinds/README.md](../../kinds/README.md)).

## 1. The root

If Lea set the organisation up in Element ([tutorial 1](01-install.md), step 5), Acme Studio exists already: keep its
ID with `ACME=$(as lea search "Acme Studio" | sed -n 's/^ *"id": "\(.*\)",\{0,1\}$/\1/p' | head -1)` and go to step 2.
Without the setup, she creates it here (the setup is then no longer offered: spaces exist).

```bash
ACME=$(as lea init "Acme Studio" --visibility internal); echo $ACME
```

```text
acme-studio~br37gp
```

`init` creates a root space of kind `organization`; Lea, who creates it, becomes its owner. The ID is a readable slug
and a short key: rename the space and the slug follows, move it and nothing changes; the key alone also resolves.
`internal` lets every member of the organisation see it (rooms stay invite-only).

## 2. The spaces below

`nodes create` answers the call in JSON; its `node` is the new space's ID. A small helper keeps it:

```bash
node_of() { sed -n 's/^  "node": "\(.*\)",\{0,1\}$/\1/p'; }
CLIENTS=$(as lea nodes create Clients --kind folder --parent $ACME | node_of)
DUPONT=$(as lea nodes create "Dupont Bakery" --kind project --parent $CLIENTS | node_of)
REDESIGN=$(as lea nodes create "Website redesign" --kind project --parent $DUPONT | node_of)
HOMEPAGE=$(as lea nodes create Homepage --kind deliverable --parent $REDESIGN | node_of)
COPY=$(as lea nodes create "Write copy" --kind task --parent $HOMEPAGE | node_of)
as lea tree --root $ACME
```

```text
Acme Studio (organization) acme-studio~br37gp  !eJkFyOQmzDTtwM1YwxO-efGJu0neXhara3C5LlNoJog
  Clients (folder) clients~6pby7v
    Dupont Bakery (project) dupont-bakery~y0350m  !eRN1a8Niv_sHyEaTZFYAejU1jY4zG4tMTfRKqMjMlnU
      Website redesign (project) website-redesign~hsrsar  !7n40g2EksNA9PyhRloPxPv1vDvlAvgbjNd24NBAaS0M
        Homepage (deliverable) homepage~chb1h1
          Write copy (task) write-copy~80xcmg
```

Organisations and projects get a Matrix space at once; folders never (they only group); deliverables and tasks get a
room when someone first opens them. Each space shows in Element under the nearest space above it.

A kind refuses what it does not accept as a child, before anything is written:

```bash
as lea nodes create Oops --kind organization --parent $COPY
```

answers (exit code 1):

```json
{
  "call_id": "01a25539-7d10-7359-b297-1528c57fdab0",
  "code": "kind_not_allowed",
  "error": "kind organization is not allowed under kind task",
  "status": "failed"
}
```

Every call, refused ones too, has a call ID and is in the journal.

## 3. Find, preview, move

```bash
as lea search homepage
as lea nodes move $HOMEPAGE --to $DUPONT --dry-run    # what would change, nothing written
as lea nodes rename $COPY "Write the copy"
as lea nodes get write-copy~${COPY#*~}             # the old slug, or the key alone, still resolve
```

`--dry-run` runs the move and rolls it back: you see the changes (`node.moved`, which parents it loses and gains) and,
once people have roles, who would gain or lose access (`impacts`). The rename answers the new ID,
`write-the-copy~80xcmg`; the old one still resolves (`"slug_match": "former"`), so `$COPY` keeps working. Keep the tree
as it is for the next tutorial.

## 4. In Matrix

Every space is a Matrix space created by `@stroma`, which holds the structure (power levels, links, names); people get
level 50 at most. Open your command center (the encrypted room Stroma's device opened for you) in any client and write `!help` or
`!tree`: the same actions, by commands. In Element Web, the Actions widget at its top has a screen for each.

Next: [roles](03-roles.md).
