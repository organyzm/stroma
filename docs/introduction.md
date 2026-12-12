# Introduction and concepts

**Stroma turns a Matrix server into an organisation.** Matrix gives accounts, sign-in, discussion rooms, end-to-end
encryption and federation. Stroma adds what an organisation needs on top, without patching the homeserver:

- **a tree of spaces**, as deep and as large as you need (organisation, teams, projects, deliverables, tasks), each a
  Matrix space or room with stable identifiers that survive renames and moves;
- **permissions that flow down the tree**, from a model you can extend, with Matrix room membership kept in line;
- **actions**: every change is an action checked against the model, built-in or one of your **capabilities** (actions on
  the outside world served by your own HTTP endpoints, in any language);
- **human approval** of sensitive actions, and **requests the server cannot forge**, sent from people's own devices;
- **agents**: an AI agent, through MCP, acts for a person within what that person delegated.

The [README](../README.md) shows it on a small studio, Acme; the [tutorials](tutorials/README.md) build it for real.

## How it fits with Matrix

Stroma is a Matrix **application service**: one account, `@stroma`, and an exclusive namespace `@stroma_*`. It works
with any homeserver that supports application services and room version 12 (Synapse is tested).

- **Postgres is the source of truth**: the tree, roles, history. Matrix is a projection: `@stroma` creates the spaces
  and rooms, holds their structure (power levels, links, names) and corrects any drift.
- `@stroma` is a member of every room it created but has **no device**: it never receives the keys of your
  discussions. The only conversations encrypted for Stroma are each person's **command center** and **Impulse** room, with `@stroma_device`.
- People sign in to Stroma's API with an OpenID token checked by **their own** homeserver.

## Concepts

| | |
|---|---|
| **Space** (node) | A place in the tree: a kind, a visibility, people with roles, a Matrix space or room (created at once, when first opened, or never, as the kind says). |
| **ID** | `slug~key` (`write-copy~k3x9a2`): the slug follows renames, the key never changes; the key alone resolves, and so do former slugs. |
| **Kind** | Your vocabulary (organisation, project, task…) and its rules: which kinds go under which, whether a room is made, whether it is encrypted ([kinds](../kinds/README.md)). |
| **Model** | Roles, permissions, visibility, the permission each action asks, the actions that wait for approval or need a device. `stroma/default` is shipped; yours extends it ([authorization](authz.md)). |
| **Role** | Given to a person on a space, it holds there and on every space below. Default: owner ⊃ member ⊃ guest. |
| **Visibility** | `private` (people with a role), `internal` (members of the root), `public` (anyone signed in). Rooms stay invite-only. |
| **Action** | Anything a person can do, reading included. Each is a folder (`actions/<namespace>/<id>/`) with its `!command` and a category (main, expert, internal). Stroma's own (`space.*`, `role.*`, `action.enable`, `approval.decide`, `delegation.*`…, neither revocable nor editable), a capability's (`quotes.draft`), or added as a package (`action.create`). Same checks, same path, same journal ([actions](actions.md)). |
| **Capability** | Your actions on the outside world: an HTTP service with a manifest (inputs, permission, approval, account) ([capabilities](capabilities.md)). |
| **Account** | Credentials a capability uses: per space (inherited) or per person (OAuth). Write-only, sealed. |
| **Request** | One call of an action. From the API, the command line, a widget, a Matrix command, or an encrypted message from a device. |
| **Command center** | A person's encrypted room with Stroma's device, opened when they get a role: every action starts there (`!create`…; a command alone opens its form in a thread), with the Tree and Actions widgets ([requests](requests.md)). |
| **Impulse** | A person's second encrypted room with Stroma: the approvals asked of them (a reply or a poll) and their news. |
| **Identity** | The master key Stroma trusts for a person: verified by emojis or a vouch, or pinned on first use. |
| **Approval** | A call held until someone who holds a permission (or the person themself, for an agent) decides, from a verified device ([approval](approval.md)). |
| **Flow** | Work Stroma does by itself: a trigger (a time, a role given, a change made by hand in Matrix, a held call) and actions. The default flows match the rooms with the tree, post news in Impulse, ask, remind and expire approvals. A flow orchestrates, never decides. |
| **Setup** | The first thing an organisation does: Stroma asks the owners named at installation, in Impulse, for its name and how its spaces nest; one owner approves it with a poll ([install](install.md)). |
| **Agent** | An account that acts for people through MCP, within their **delegations**: which actions, where, until when ([agents and MCP](mcp.md)). |
| **Widget** | A screen in a Matrix client: the Tree, Actions (the generic form of every action), capabilities' and received actions' screens, in the command center ([widgets](widgets.md)). |

## Where to go next

- Install: [the installation guide](install.md), or [tutorial 1](tutorials/01-install.md) on a throwaway homeserver.
- Build on it: the [API and command line](api.md), [`@matrix-stroma/sdk`](../sdk/README.md), [capabilities](capabilities.md).
- Before production: [security and its limits](security.md), [operations](operations.md).
