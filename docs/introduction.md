# Introduction

**Stroma turns a Matrix space into an organisation. Actions are the key.**

This page is for the people who run an organisation: a founder, a team lead, an office manager. It explains the few
ideas Stroma is made of, in the order you meet them. Developers will find the same story with the code in
[For developers](developers.md).

## The ideas

| | |
|---|---|
| **Action** | Anything someone does in the organisation: create a space, move it, give a role, invite someone, approve a request, send an e-mail from the project's mailbox. Even reading (the tree, who is in a space) is an action. Each has a short command word (`!create`, `!move`, `!grant`) and a screen in the Actions widget. Stroma comes with its own; your organisation adds others ([actions](actions.md)). |
| **Command center** | Your private, encrypted room with Stroma. Write an action's word there and Stroma asks what it needs, one question at a time (polls for the choices), then says what it did, in a sentence. In Element Web, the **Actions** widget at the top of the room shows the same actions with their screens ([requests](requests.md)). |
| **Impulse** | Your second room with Stroma: what waits for your approval and the news that concerns you. One tap on a poll answers. |
| **Spaces** | Your organisation as a tree: the organisation, teams, clients, projects, tasks, as deep as you need. Each is a Matrix space or room. Moves keep history, links and addresses. |
| **Rights** | A role given on a space holds there and on everything below it: owner, member, guest out of the box. Who sees a space follows (private, the whole organisation, or public). Stroma invites people to the rooms their role opens and removes them when it ends ([authorization](authz.md)). |
| **Approval** | Some actions wait for someone: archiving a project for an owner, an e-mail to a client for its manager. They decide in Impulse; whoever asked is told. An agent never approves ([approval](approval.md)). |
| **Agent** | An AI assistant with its own account, acting for one person within what they delegated: which actions, where, until when. It goes through the same checks as a person ([agents](mcp.md)). |
| **Trace** | Every action is recorded, done, waiting or refused, and a short line appears in the space's room: who, what, how it ended. Reads are not recorded unless you ask. |
| **Flow** | Work Stroma does by itself, made of actions: keeping the rooms in line with the tree, reminding approvers, telling people their news. An owner sees them (`!flows`), starts and stops them. |
| **Setup** | The first thing an organisation does: Stroma asks the owners named at installation, in Impulse, its name and how its spaces nest; one owner approves, and the organisation exists ([install](install.md)). |

## A day at Acme Studio

Lea runs Acme Studio; Tom leads the website project of a client, Dupont Bakery; Ms Dupont follows her website.

- Lea writes `!create` in her command center; Stroma asks the name (Website redesign), where it goes (under Dupont
  Bakery), its kind (project, in a poll). ✅ *Website redesign is created.*
- She opens the Actions widget, picks **Give a role**, chooses Website redesign in the tree, Tom among the people of
  Acme, *Member*. The plate reads *Tom will be member in Website redesign and everything below it*; she confirms.
  Tom is invited to the project's rooms.
- Tom asks to e-mail Ms Dupont from the project's mailbox. That action waits for an owner: Lea gets it in Impulse
  and approves with the poll; Tom reads *approved by Lea, done*.
- Tom's assistant (an agent) creates the tasks of the week in the project, because Tom delegated that to it until
  the end of the month. It cannot archive anything: Tom did not delegate that, and could not have, since he does not
  hold it himself.

## Underneath

What makes the above trustworthy, for the curious:

- Stroma is a Matrix **application service**: it works next to your Matrix server (Synapse, the Conduit family)
  without changing it. Its account, `@stroma`, creates and administers the rooms of your spaces; it has no device in
  them, so it never reads your discussions. The only conversations encrypted for Stroma are each person's command
  center and Impulse.
- **Postgres is the source of truth** for the tree and the rights; Matrix shows them. Stroma corrects any change made
  by hand in Matrix that contradicts them.
- **One path for every action**: whatever starts it (a command, a widget, the API, an agent, a flow), it is checked
  against the model, held for an approval when the model says so, run, recorded.
- **Requests the server cannot forge**: a request is an encrypted message from your own device, which Stroma checks
  (your device, signed by your identity, the identity Stroma trusts for you) before it acts ([security](security.md)).
- The words of the code, for reference: a space is a *node*, an action served by your developers' service is a
  *capability*, a call waiting for approval is *held*. Identifiers (`write-copy~k3x9a2`) stay the same through
  renames and moves.

## Where to go next

- Set it up: [the installation guide](install.md), then [tutorial 2](tutorials/02-organisation.md).
- See it: [the site](https://organyzm.github.io/stroma/), Acme Studio's year with Stroma, in real screenshots.
- Build on it: [For developers](developers.md), the [API](api.md), [actions](actions.md), [capabilities](capabilities.md).
