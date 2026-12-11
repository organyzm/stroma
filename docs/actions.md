# Actions

Everything a person, an agent or Stroma itself does in an organisation is an **action**: creating a space, moving it,
giving a role, approving a call, enabling a capability, reading the tree. Matrix carries them, verified, from a person to
Stroma and from a space to another; Stroma checks each one against the model (who may do what, where), runs it, and keeps
a trace. This page describes what an action is, where it lives and how to add one.

## One folder per action

Every action is a folder `actions/<namespace>/<id>/` with the same format:

```
actions/stroma/space.create/
  action.toml           what the action is (below)
  input.schema.json     its input (JSON Schema 2020-12), when the manifest does not use the short form
  widget/               optional: its own screen (static files)
```

The actions Stroma ships are in `actions/stroma/` (embedded in the binary at build time): they are the **socle**. They are
neither revocable nor editable; a model only decides **who may launch them** (`actions:` of the model, see `authz.md`).
Actions received later (`action.create`, below) use the same format, in their own namespace.

### `action.toml`

```toml
id = "space.create"              # the action's name, unique in the catalog
command = "create"               # !create in a command center
aliases = ["new", "créer"]       # other words for it (unique in the catalog too)
category = "main"                # main | expert | internal
summary = "Create a space under a parent, or at the top level."
executor = "builtin"             # builtin (Stroma's code) | http (a capability) | actions (other actions)
mutates = true
journal = true                   # false only for an action that changes nothing (the reads)
input = "input.schema.json"      # a JSON Schema file of the folder, or an [input] table (short form)
args = ["kind", "name..."]       # positional words of the command; the last one may take the rest
keywords = { under = "parent" }  # "under <x>" sets parent
depends_on = []                  # the actions it calls (executor actions)
approval = { by = "manage", when = "agent" }   # optional: the same rule as the model's approvals: (the model wins)
device = false                   # true: only from a checked device (added to the model's device:)

[targets]                        # input fields naming a space: the permission asked there (the model may set another)
parent = "contribute"
```

Other fields: `version`, `former_ids` (names it had before: `action.enable` was `capability.enable`; both are
accepted, by the API, the commands, models, approval rules and delegations), `output = "private"` (the output goes to the
caller only, never journaled nor held), `kinds` (offered only in spaces of these kinds), `service` (executor `http`: the
capability that serves it), `widget` (its page in the folder), `[[steps]]` (executor `actions`).

**The short form of the input** (instead of a schema file): one line per field.

```toml
[input]
node = "node:contribute"         # a space (a target, with the permission asked there); "node" alone asks view
text = "string"                  # string, integer, number, boolean, object, array, email
mood = "choice:good|bad?"        # a choice; a trailing ? makes the field optional
pin = "secret?"                  # write-only: journaled as [secret], never held, never in a message
```

A field may also be a table: `{ type = "node", permission = "manage", summary = "…", required = false }`.

The catalog's JSON form of an action (`GET /_stroma/v1/actions`) is its input schema with `title` (the id),
`description` (the summary) and `x-stroma` (everything else).

## Categories and commands

- **main**: offered first. `!help` lists them: `create`, `rename`, `describe`, `move`, `archive`, `restore`, `invite`,
  `grant`, `revoke`, `decide` (an approval), `ask` (access), and the reads `view`, `list`, `tree`, `help`.
- **expert**: offered on demand, `!help expert`: `kind`, `visibility`, `link`/`unlink` (a second parent), `adopt`,
  `open` (create a space's room), `resend`/`uninvite`, `vouch`, `enable`/`disable` (a capability on a space), `account`,
  `connect`, `agent`/`unagent`, `delegate`/`undelegate`, `add-action`/`update-action`/`revoke-action`.
- **internal**: never offered (`accept` an invitation, `take` a role where the model opens an entry, `join` a room on
  demand): reached by a link or a widget, still checked like any other.

Every action has one `!command`, taken from its manifest; two actions with the same word (or alias) are refused when
the catalog is loaded. In a command center:

```
!create project "Dupont SA" under clients~k3x9z2
!move dupont~k3x9z2 under top
!grant acme~ab12cd @bob:example.org member
!tree
!help expert
!space.rename node=dupont~k3x9z2 name="Dupont SA"      the full name works too, with field=value
```

A command that misses something opens its **form** (stroma-16): a thread of the command center where Stroma asks the
missing fields one at a time, a poll for a choice, a one-time link for a secret, then the recap to confirm; the
**Actions** widget is the same form in Element Web ([requests](requests.md)). `!adopt` is not one action: it walks a room
and its children, then calls `space.adopt` for each.

## Reading is an action

`space.view` (a space: name, kind, description, parents, the spaces right below it that you see, its room),
`space.list` (the spaces right below a space, or at the top), `space.tree` (the tree you see) and `action.list` (`!help`)
go through the same path as every other action: the catalog, their schema, the model's Authorizer (`view` on the space),
the Gate. Only what the person may see is answered. A read that goes through is **not journaled** (`journal = false` in
its manifest); a read refused is, like every request that does not go through. Messages are not actions: Matrix serves
them, Stroma never reads them (`message.read` and `message.write` stay permissions of the model).

## Actions made of actions

```toml
id = "team.setup"
command = "setup"
executor = "actions"
depends_on = ["space.create", "role.grant"]
[input]
node = "node:contribute"
name = "string"
lead = "string"
[[steps]]
action = "space.create"
input = { kind = "project", name = "{{input.name}}", parent = "{{input.node}}" }
[[steps]]
action = "role.grant"
input = { node = "{{steps.0.node}}", user = "{{input.lead}}", role = "owner" }
```

Each step is a call of its own through the whole path, **for the person who launched the composed action**: her rights
decide every step, so a composed action never gives more than she has. A step must be declared in `depends_on`; the
dependencies must exist and never loop; composed actions nest at most 4 deep. Every step is journaled under the composed
call (`parent_call`). A step that fails or waits for an approval stops the sequence: the steps before it stay done, the
ones after it do not run. `{{input.x}}`, `{{steps.N.node}}`, `{{steps.N.output.y}}` and `{{actor}}` are replaced; a
whole string by the value, else inside the text.

## Adding, changing, removing an action

An owner of the organisation (`manage` on its top-level space) sends the action's folder as a zip, then adds it:

```sh
curl -X POST $STROMA/_stroma/v1/action-packages -H "Authorization: Bearer $TOKEN" -F package=@team.setup.zip
# → { "upload": "up_…", "action": { "id": "team.setup", … } }
curl -X POST $STROMA/_stroma/v1/actions/action.create -H "Authorization: Bearer $TOKEN" \
  -d '{"node": "acme~ab12cd", "upload": "up_…"}'
```

- **No code runs from a package.** It holds `action.toml`, JSON files and `widget/` with static files only (HTML, CSS,
  JavaScript for the browser, images, fonts); no executable file, no link, no path outside the folder. Its executor is
  `http` (a capability this Stroma already serves: `service` names it, the id is `<service>.<name>`) or `actions`.
- Its namespace is its own: never Stroma's (`space`, `role`, `member`, `action`, …).
- `action.update` replaces it by a new version (same id); `action.revoke` removes it. The actions that depend on a
  removed one become **unavailable** (the preview of `action.revoke` lists them; a call answers `unavailable`); adding it
  back makes them available again.
- The three are expert actions: by default the organisation's owners (`manage`), and an agent acting for them waits for
  their approval (`approval = { by = "manage", when = "agent" }`). A model may change both.
- A received action's `approval` applies from the next start of the daemon (the model's `approvals:` apply at once).
- Its widget is served from **another origin** than the API (`[widgets] origin` in the daemon's configuration, a host
  pointed at the daemon): `GET /_stroma/v1/action-widgets/<id>/<path>` answers only there. Without it, received widgets
  are not served.

From the command center (stroma-16): `!add-action <space>` (or `!update-action`) opens its form in a thread; send the
zip there, or the files one by one then `done`. The files are kept as an upload of the person, checked like any
package, then the recap is confirmed as any form.

## Capabilities are actions too

A capability's `capability.toml` (see `capabilities.md`) is read as before; each of its actions joins the catalog as an
action whose executor is `http` (`service` = the capability's name), category `main` unless its `[actions.x]` says
`category = "expert"`, with the `command`, `aliases` and `args` it may declare (none: `!mail.send field=value` only).
Nothing else changes for a capability: same manifest, same calls, same signatures.
