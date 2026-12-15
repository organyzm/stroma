# Stroma

**Turn a Matrix space into an organisation. Actions are the key.**

Your team already talks in Matrix (Element, on your own server or someone else's). Stroma adds what an organisation
needs around those conversations: spaces inside spaces as deep as your work goes, who may do what in each of them,
and **actions**, the things people do there (create a project, move it, give someone a role, invite a client, send
an e-mail), checked, approved when they should be, and written down.

> **Status: early.** Stroma 0.1 runs in production behind one organisation. Everything below works today in Element
> Web, unless marked otherwise; Element X gets the same questions and polls (checked in Element Web on our test bench). See it with real screenshots: [organyzm.github.io/stroma](https://organyzm.github.io/stroma/).

## Your command center

Each member of the organisation gets a private, encrypted room with Stroma: their **command center**. Everything
starts there.

> **Lea:** !create
> **Stroma:** What is its name? *(a thread opens: the name, then where it goes, then its kind, in a poll)*
> **Lea:** Website redesign
> …
> **Stroma:** ✅ Website redesign is created.

Each action has a short word (`!create`, `!move`, `!grant`, `!invite`, `!archive`; `!help` lists them). Write it
alone and Stroma asks what it needs, one question at a time, with polls for the choices. In Element Web the
**Actions** widget of the command center shows the same actions, each with its own screen: you pick the space in the
tree, the person among the people of that space, and Stroma says in plain words what will happen before you confirm
(`Dupont Bakery will move under Clients.`).

Stroma's answers are sentences with the names of spaces and people, never codes.

## Impulse: what waits for you

Each member gets a second room with Stroma, **Impulse**: the requests waiting for their approval, and the news that
concerns them (a role received, a request approved or rejected). An approval is one tap on a poll, in Element on the
desktop or on the phone.

## Who may do what

Roles are given on a space and hold on everything below it. Out of the box: **owner** (everything, including giving
roles), **member** (works there: writes, creates, runs actions), **guest** (sees and talks). A client invited as a
guest on her project sees that project and nothing else.

| In "Write copy" | See it | Write there | Move it | Send the client an e-mail |
|---|---|---|---|---|
| Lea, owner of Acme | ✅ | ✅ | ✅ | ✅ |
| Tom, member of the project | ✅ | ✅ | ❌ | ⏳ waits for an owner |
| Ms Dupont, guest | ✅ | ❌ | ❌ | ❌ |

Stroma keeps the Matrix rooms in step: people are invited where their role holds and removed when it ends. Move a
space and everything follows; rooms keep their history and their links.

A few rules hold whatever you configure: a space always keeps an owner, nobody gives a role they do not hold, an agent
never approves anything, and every request is recorded.

## Add an action

Stroma comes with its own actions (spaces, roles, invitations, approvals, flows). Your organisation adds the ones it
needs: send an e-mail from the project's mailbox, open a ticket, draw up a quote. An action is a small folder (what
it asks, who may run it, whether it waits for an approval); an owner adds it by sending its zip (`!add-action`, or the
Actions widget). No code runs from that zip: the action calls a service your developers run, or chains other actions.
Every added action gets the same command word, form, widget and checks as Stroma's own.

## Agents

An AI agent (Claude, or any assistant that speaks MCP) gets its own account and does what its person delegated to it,
in the spaces they chose, for a limited time. It sees the same actions as a person and goes through the same checks;
what it asks that should wait for someone, waits, and it never approves. Take the delegation back and it stops.

A space can also be connected to a Discord channel or a Signal group: people there write in their own name once they
link their account, and call the space's agent from there ([channels](docs/channels.md)).

## Approval and trace

The model says which actions wait for someone: archiving a project waits for an owner, an e-mail to a client waits
for the project's manager. The request appears in their Impulse; they approve or reject it; the person who asked is
told. Every action, done, waiting or refused, is recorded, and a line appears in the space's room: who did what,
and how it ended.

Requests reach Stroma as encrypted messages from the person's own device, which Stroma checks before acting: even
the server hosting your Matrix accounts cannot make Stroma believe someone asked for something they did not.

## Things Stroma does by itself

Stroma's routine work is made of **flows**: a trigger (a time, a role given, a change made by hand in Matrix) and
actions, run and recorded like any other: matching the rooms with the tree, reminding approvers, telling people their
news. An owner sees them with `!flows` and starts or stops them.

## Installing it

For the person who runs your Matrix server, it is one command:

```bash
stroma init --homeserver https://matrix.acme.example --owner @lea:acme.example \
            --public-url https://stroma.acme.example --synapse /etc/synapse/homeserver.yaml
systemctl restart synapse && docker compose up -d
```

Then the owners named there find their command center and Impulse in Element. Each one verifies Stroma once (the
member Stroma → Verify, the same emojis on Stroma's page). Stroma asks them a few questions (the organisation's name,
how its spaces nest), and the first owner who approves the setup starts the organisation.
Nothing else to install. The [installation guide](docs/install.md) has every step.

## Where it stands

- Works with any Matrix server that supports application services (Synapse, the Conduit family), with Element Web,
  Element Desktop and Element X. Element X shows no widgets yet: the threads of questions do the same there.
- People from other Matrix servers are designed for (they hold roles like anyone else) but not tested yet.
- Coming: flows a person sets up for themself (a plan of actions with its own trigger).

## For developers

Stroma is a Matrix application service in Rust, with Postgres, an HTTP API (`/_stroma/v1`), a TypeScript SDK
([`@matrix-stroma/sdk`](sdk)), a widget SDK ([`@matrix-stroma/widget-sdk`](widgets/sdk)) and an MCP server for
agents. Developers write **capabilities** (services that run your organisation's actions) and adjust the
authorization model: [developer overview](docs/developers.md), [documentation](docs/README.md),
[architecture](docs/architecture.md), [changelog](CHANGELOG.md).

```bash
cargo test --workspace && bash ci/npm-test.sh
```

## Contributing, security, license

Issues and pull requests are welcome ([CONTRIBUTING.md](CONTRIBUTING.md)); report vulnerabilities privately
([SECURITY.md](SECURITY.md)). The server is AGPL-3.0-or-later ([LICENSE-AGPL](LICENSE-AGPL)); the SDKs, schemas and
the actions' folders are Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), so your own actions and apps may use any license.
