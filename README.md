# Stroma

**Turn a Matrix server into an organisation.**

> **Status: early development.** The first deliverable works: `stroma-graph`, the tree of spaces
> (kinds, stable IDs, moves with preview, archive), stored in Postgres and mirrored as Matrix spaces,
> with commands in each person's encrypted command center, the "Tree" and "Actions" widgets and the HTTP API `/_stroma/v1`.
> Permissions come from the model (`stroma/default`, roles inherited down the tree, OpenFGA optional) and
> room membership follows roles. Requests sent from a person's device in their command center are checked
> by Stroma before they run (rule R3, verification by emojis on `/_stroma/verify`). Actions the model marks for
> approval wait until someone who holds the right approves from a verified device. Capabilities (actions on the outside world,
> any language, a manifest and a signed HTTP endpoint) run through the same path, with sealed accounts
> ([capabilities](docs/capabilities.md), [example](examples/capabilities/send-email)). The stable API `/_stroma/v1`,
> [`@matrix-stroma/sdk`](sdk) (TypeScript: sign in, typed calls, `capability()` and `serve()`) and the `stroma` command line are
> there for your own front ends, scripts and capabilities. AI agents act for people through the MCP server on
> `/_stroma/mcp`, with their own accounts and the delegations people send them ([agents and MCP](docs/mcp.md)). This
> README describes the target; see [Roadmap](#roadmap).

**Get Stroma 0.1.0**: the daemon's image `ghcr.io/organyzm/stroma:0.1.0` ([installation guide](docs/install.md)), the
TypeScript packages [`@matrix-stroma/sdk`](sdk) and [`@matrix-stroma/widget-sdk`](widgets/sdk) on npm, the source
`git clone --branch v0.1.0 https://github.com/organyzm/stroma.git`. What changed: [CHANGELOG](CHANGELOG.md).

**See it in Element**: [organyzm.github.io/stroma](https://organyzm.github.io/stroma/) shows each feature below with real
screenshots of Element Web on Stroma's test bench, taken by a script ([site/](site/README.md)).

Matrix gives you accounts, sign-in, discussion rooms, end-to-end encryption and federation. Stroma adds what an organisation needs on top:

- **Deep nesting.** Projects, deliverables and tasks are spaces too, each with its own discussion and members, thousands of them, as deep as you need.
- **Permissions that flow.** A role given on a space applies to every space below it. Stroma ships a default authorization model, and you can extend or override it.
- **Actions.** Everything a user can do is an action checked against the model: the built-in ones (view, create, move, write, invite…) and your **capabilities**, actions on the outside world (open an issue, send an e-mail, create an invoice), served by your own HTTP endpoints.
- **Moves.** Reorganise freely. IDs, links and history survive, and permissions follow the new place.
- **Human approval.** Sensitive actions wait for someone who holds the right.
- **A command center per person.** Each member gets a private, encrypted room with Stroma where every action starts: `!create`, `!move`… Written alone, a command opens its form, a thread of questions (polls for the choices, a one-time link for a secret) or the Actions widget in Element Web; a second room, **Impulse**, brings the approvals asked of them and their news.
- **Requests the server can't forge.** A request reaches Stroma as an end-to-end encrypted message from the user's own device, in their **command center** with Stroma. Stroma checks where it came from before it acts, with the keys Matrix already manages.
- **Any Matrix client.** Launch and approve actions from Element or any other client, not only from your own front end.
- **Agents.** An MCP server lets an AI agent act on behalf of a Matrix user: never beyond that user's rights, and only within what the user delegated.

You write capabilities, and adjust the model if the default doesn't fit. Stroma does the rest.

### A discreet bot

Stroma is a Matrix application service with one account, **`@stroma`**. It creates and administers the rooms of your spaces and is a member of each of them: your own front end can hide it, Element shows it. It has **no device** in those rooms, so it never receives the keys of your discussions. The only conversation encrypted for Stroma is each person's command center, where requests and approvals are sent.

---

## Quickstart: a small studio

**Acme Studio** builds websites for clients. Lea runs the studio, Tom works on projects, and the bakery's owner follows her own website.

```
Acme Studio                     organisation   internal   Lea: owner
└── Clients                     folder
    └── Dupont Bakery           client
        └── Website redesign    project                   Tom: member
            └── Homepage        deliverable               Ms Dupont: guest
                └── Write copy  task
```

### 1. The model: start from the default

```yaml
# stroma.model.yaml
extends: stroma/default           # roles, visibility, built-in actions (see below)
kinds: [organisation, folder, client, project, deliverable, task]
```

That's all Acme needs. The default model gives you three roles (owner, member, guest), visibility (private, internal, public) and the permissions of every built-in action.

### 2. Two capabilities

A capability is an HTTP service you run, anywhere, in any language. Its manifest, `capability.toml`, declares its actions, their inputs, the permission each requires, optional approval and the account it uses; Stroma checks every call against the model and only then calls your endpoint, signed, passing the account to use ([format](docs/capabilities.md), [a capability in plain Python](examples/capabilities/send-email)). [`@matrix-stroma/sdk`](sdk) makes this short in TypeScript ([an example](examples/capabilities/tickets)):

```ts
// capabilities/github.ts
import { capability } from "@matrix-stroma/sdk";

export default capability({
  name: "github",
  account: "user",                         // each user connects their own GitHub (OAuth)
  actions: {
    createIssue: {
      requires: "contribute",
      approval: { when: "agent", by: "self" },   // an agent's issue waits for its user's OK
      input: { repo: "string", title: "string", body: "string?" },
      async run({ input, account }) {
        const res = await fetch(`https://api.github.com/repos/${input.repo}/issues`, {
          method: "POST",
          headers: { Authorization: `Bearer ${account.token}` },
          body: JSON.stringify({ title: input.title, body: input.body }),
        });
        return { url: (await res.json()).html_url };
      },
    },
  },
});
```

```ts
// capabilities/mail.ts
import { capability } from "@matrix-stroma/sdk";

export default capability({
  name: "mail",
  account: "space",                        // one shared mailbox, set on a space, inherited
  actions: {
    send: {
      requires: "contribute",              // members may ask to e-mail the client...
      approval: { by: "manage" },          // ...an owner approves before it leaves
      input: { to: "string", subject: "string", text: "string" },
      async run({ input, account }) { /* send with account.smtpUrl */ return { sent: true }; },
    },
  },
});
```

```ts
// capabilities/server.ts: serves the manifest and the actions over HTTP
import { serve } from "@matrix-stroma/sdk";
import github from "./github";
import mail from "./mail";

serve([github, mail], { port: 8090 });     // Stroma signs every call it makes to you
```

`npx stroma-sdk manifest capabilities/github.ts --out manifests/` writes the `capability.toml` Stroma loads; `serve()`
checks each call's signature, runs a call ID once (a retry gets the first answer), hands `run` the account, the settings
and `api` (a client bound to the call's token, for the actions the manifest `calls`), and serves the capability's widget.

### 3. Install Stroma next to your homeserver: one command

```bash
stroma init --homeserver https://matrix.acme.example \
            --owner @lea:acme.example \
            --public-url https://stroma.acme.example \
            --synapse /etc/synapse/homeserver.yaml      # adds Stroma to Synapse (a backup copy is kept first)
systemctl restart synapse && docker compose up -d
```

That is the administrator's only gesture. `stroma init` generates every secret, the registration file for the
homeserver, the configuration (`stroma.toml`, the owners in `[setup] owners`) and a compose file (Postgres and the
daemon). On the Conduit family (Conduit, conduwuit, tuwunel) it prints the message to paste in the admin room instead.

At its first start, Stroma asks Lea, in Element, to set the organisation up: she gets her **command center** and her
**Impulse** room, accepts Stroma's verification request, answers a few questions in a thread (the organisation's name,
how its spaces nest, chosen in a poll; the list of what members will be able to do, nothing to install), then approves
the setup with a poll. With several owners, the first one who approves is enough; the others read "Approved by Lea".
The setup is itself an action, approved and logged: it loads the kinds, creates the organisation, names the owners and
starts the default **flows** (Stroma matching the rooms with the tree, approval reminders, news in Impulse).

```bash
stroma install capabilities/mail.toml --url https://caps.acme.example   # checks a capability's manifest, prints its entry
```

A full, commented configuration is in [`deploy/stroma.example.toml`](deploy/stroma.example.toml). OpenFGA is optional.
The [installation guide](docs/install.md) has every step; [tutorial 1](docs/tutorials/01-install.md) runs them on a
throwaway homeserver.

### 4. Build the organisation

After the setup, Lea builds the tree from her command center (`!create`, `!grant`…), or from your own front end:

```ts
import { signInWithPassword } from "@matrix-stroma/sdk";

const s = await signInWithPassword({                            // as Lea, a local account (MAS)
  api: "https://stroma.acme.example", homeserver: "https://matrix.acme.example", user: "lea", password,
});                                                             // or signInWithMatrix: anyone's own homeserver

const [acme]   = await s.spaces.search("Acme Studio", { kind: "organisation" });   // made by the setup
await s.spaces.setVisibility(acme, "internal");
const clients  = await s.spaces.create({ name: "Clients", kind: "folder", parent: acme.id });
const dupont   = await s.spaces.create({ name: "Dupont Bakery", kind: "client", parent: clients.id });
const redesign = await s.spaces.create({ name: "Website redesign", kind: "project", parent: dupont.id });
const homepage = await s.spaces.create({ name: "Homepage", kind: "deliverable", parent: redesign.id });
const copy     = await s.spaces.create({ name: "Write copy", kind: "task", parent: homepage.id });

await s.roles.grant(redesign, "@tom:acme.example", "member");
await s.roles.grant(homepage, "@dupont:bakery.fr", "guest");

await s.capabilities.enable(acme, "mail", { account: { smtpUrl: process.env.SMTP_URL } });
await s.capabilities.enable(redesign, "github");    // Tom and Lea each connect their GitHub on first use
```

The same from a terminal: `stroma nodes create Clients --kind folder --parent <id>`,
`stroma grant …`, `stroma enable <node> mail --account-file mailbox.json`, or any action with `stroma call <action> key=value…`.

Every space gets a stable ID such as `write-copy~k3x9a2`, a readable slug plus a short key. Rename it and the slug follows; move it and nothing changes. Every space is a Matrix space you can open in Element, and rooms are created only when someone first talks or acts. The same tree can be built from the "Tree" widget or by commands sent to `@stroma`.

With `identity: "verified"`, each person verifies Stroma once, like a new device: Element shows emojis, the Stroma verification page shows the same ones, they confirm. Or a verified owner vouches for them (see below).

### 5. Who can do what, from the task "Write copy"

| Who | `space.view` | `message.write` | `space.move` | `github.createIssue` | `mail.send` |
|---|---|---|---|---|---|
| Lea | ✅ | ✅ | ✅ | ✅ | ✅ runs at once (she is her own approver) |
| Tom | ✅ | ✅ | ❌ | ✅ | ⏳ waits for an owner |
| Ms Dupont | ✅ | ❌ | ❌ | ❌ | ❌ |

Built-in actions and capabilities are checked the same way, through the same path, and both show up for agents.

### 6. Approval

```ts
const req = await tom.call("mail.send", {                       // tom: Tom's own session
  node: copy.id, to: "contact@bakery.fr", subject: "Your homepage", text: "First draft is ready.",
});
// → { status: "held", call_id: "0193…", reason: "waits for manage on Write copy" }

await lea.approvals.list();                                     // Lea sees what waits for her
await lea.withDevice(commandRoom({ client, room, ns, stroma })).approvals.approve(req.call_id);
// → from Lea's own device (her Matrix client, its keys): the mail leaves, "asked by Tom, approved by Lea"
await tom.wait(req.call_id);                                    // → { status: "done", output: { sent: true } }
```

The request is announced in the space's room, and each approver receives it in their **Impulse** room, with a poll to answer. Approvals expire after 7 days unless you set `expires`.

### 7. From Element, without your front end

Tom writes in his **command center**, his encrypted room with Stroma (opened when Lea gave him his role):

> **Tom:** write-copy~k3x9a2 mail.send to=contact@bakery.fr subject="Your homepage" text="First draft is ready."
> **Stroma:** Waiting for an owner's approval.

Lea gets it in **Impulse**, her second room with Stroma, followed by a poll (✅ Approve / ⛔ Reject):

> **Stroma:** Tom asks `mail.send` in "Write copy" (to contact@bakery.fr, "Your homepage"). Reply **approve** or **reject** to this message.
> **Lea** *(replying, from her phone)*: approve
> **Stroma:** Sent. Asked by Tom, approved by Lea.

It's the same request, checked the same way: the messages are encrypted and come from Tom's and Lea's devices. Approvals are replies or poll answers, never reactions, because Matrix doesn't encrypt reactions and the server could forge them. A command written alone (`!create`) asks what it needs in a thread, one question at a time; in Element Web the **Actions** widget of the command center is the same form. Stroma never needs to read the discussions of "Write copy" itself.

### 8. Reorganise

```ts
const shop = await s.spaces.create({ name: "Online shop", kind: "project", parent: dupont.id });
await s.spaces.move(homepage, shop, { dryRun: true });       // who gains or loses access
await s.spaces.move(homepage, shop);
await s.spaces.setKind(copy, "deliverable");                 // a task grew up
```

- Roles granted on the moved space stay: Ms Dupont keeps hers.
- Inherited roles are recomputed: Tom loses his rights there, since his role came from Website redesign (Acme being internal, he still sees it).
- Capabilities and shared accounts now come from the new parents.
- IDs, discussions and call history don't move or break; old paths keep resolving.

### 9. Let an agent work for Tom

```json
{ "mcpServers": { "acme": { "url": "https://stroma.acme.example/_stroma/mcp" } } }
```

The agent has its own Matrix account (`@stroma_agent_claude:acme.example`, or any account that registered itself as an
agent) and signs in with it: OAuth 2.1 with MAS, any homeserver's own sign-in, or the token exchange of a Matrix OpenID
token. Tom delegates, from his own device:

```ts
await tom.withDevice(commandRoom({ client, room, ns, stroma })).call("delegation.grant", {
  agent: "@stroma_agent_claude:acme.example", node: redesign.id,
  actions: ["space.create", "github.createIssue"], until: "2027-01-31",
}, { via: "device" });
```

(the same structured request from any Matrix client in his command center; asked through the API, it waits for
his confirmation in Impulse).

> **Tom:** open an issue for the homepage copy
> **Agent:** *calls `github.createIssue` in "Write copy" for @tom* → waiting for your approval.
> *Tom answers the poll in Impulse, on his phone* → issue #12 created.
> **Tom:** and e-mail Ms Dupont about it
> **Agent:** I can't: `mail.send` isn't in what you delegated to me.

The agent's tools are the actions Tom delegated (and `call_action` for others, which wait for Tom); every call is checked
as Tom, so a delegation never exceeds his rights; once it expires or Tom revokes it, the agent's calls are refused. Secrets
(`account.*`) never go through an agent, and an agent never approves anything. See [agents and MCP](docs/mcp.md).

---

## The default model

[`models/default.yaml`](models/default.yaml) (excerpt; your model `extends: stroma/default` and adds to it):

```yaml
roles:                   # a role holds on its space and everything below it
  owner:  {includes: [member]}
  member: {includes: [guest]}
  guest:  {}
permissions:             # and every role that includes one of these
  view: [guest]
  contribute: [member]
  manage: [owner]
  grant: [owner]         # give roles; open it to members if you like
  moderate: [owner]      # level 50 in the rooms
  approve: [owner]
  delegate: [guest]
visibility:              # who else may view; rooms stay invite-only either way
  default: private       # private: people with a role; internal: members of the root; public: anyone signed in
actions:                 # the permission asked on each node an action names
  space.create:   {parent: contribute}
  space.move:     {node: manage, from: manage, to: contribute}
  space.archive:  {node: manage}
  role.grant:     {node: grant}
  message.write:  {node: contribute}
  action.enable: {node: manage}
  account.set:    {node: manage}
  delegate:       {node: delegate}
  # …
```

**Rules no model can override**
- A space always keeps at least one owner.
- You can't grant a role you don't hold.
- A delegation never exceeds the delegator's rights, and an agent never approves.
- Every request comes from a checked device and is recorded in its space.

**Kinds** are your vocabulary (project, task, client…) and Stroma only enforces them where you ask, for example which kinds may sit under which, or that a kind's rooms are encrypted. **Visibility** is built in, because it has to match Matrix. Room membership is managed by `@stroma` from the model.

## Requests the server can't forge

Matrix proves who wrote an encrypted message **to the people who receive it**. Each person has a command center with Stroma, where Stroma is a recipient: every request, approval and delegation reaches Stroma there as an encrypted message, so the homeserver can delay or block it but can't invent it. There are three levels of proof.

### Level 1: Stroma checks the device (always on)

Before acting, Stroma requires, at the moment of the request:
- the message came from the device that holds its encryption key (keys forwarded, imported or restored from backup are refused);
- that device is signed by its user's master key (cross-signing);
- that master key is the one Stroma trusts for the user, and hasn't changed since.

Nothing to do on your side: the SDK and any Matrix client send messages this way. A device the user didn't sign, or an identity that was reset, is refused until verified again.

The only choice is `identity`, how a user's master key is trusted the first time:

| | How | Protects against the server |
|---|---|---|
| `tofu` | The first key seen is pinned. | From the second request on. The very first key comes from the server. |
| `verified` | The user compares emojis (or scans a QR code) between their Matrix client and the Stroma verification page, served by Stroma over HTTPS, not through Matrix. Or a verified owner **vouches** for them (`member.vouch`): the owner checks the user's key and sends Stroma a signed attestation. | From the start. |

`tofu` is easier to start with; `verified` is the one to use when you don't fully trust your host.

### Level 2: witnesses (optional, on approvals)

```ts
approval: { by: "manage", witnesses: ["@notary:audit.example"] }
```

Approvers and witness accounts, ideally on another homeserver, receive the same encrypted request and check it on their own. A forgery would have to fool every one of them. Still pure Matrix, no extra cryptography.

### Level 3: portable proofs (optional, later)

Levels 1 and 2 convince those who were there. Matrix encryption is deliberately deniable: it can't prove authorship to an outsider later. Element can't sign a request with its device key, so portable proofs need a client that does: the Stroma SDK will also sign each request with the device's own signing key, and `s.calls.proof(id)` will export the request, the signatures and the public keys of the moment, checkable offline. Requests from clients that don't sign (Element) stay at levels 1 and 2. This sits behind a replaceable interface: if Matrix adopts client-owned cryptographic identities (MSC4080) or MLS, Stroma will switch to the native signature.

## Concepts

Spaces, IDs, kinds, the model, roles, actions, capabilities, accounts, requests, command centers, identities, approvals,
flows, agents and widgets: [introduction and concepts](docs/introduction.md).

## Interfaces

- **HTTP API**: `/_stroma/v1` ([API](docs/api.md), [OpenAPI](docs/openapi-v1.json)): spaces (the tree in pages, search, resolve id), `can`, the catalog and the generic call of any action, previews, approvals, one's journal, capabilities and accounts. People authenticate with a Matrix OpenID token, checked with their own homeserver.
- **Actions**: every action is a folder (`actions/stroma/<id>/`: `action.toml` and its input), with its `!command`
  (`!create`, `!move`, `!grant`…; `!help` lists the main ones, `!help expert` the others). Reading is an action too
  (`!view`, `!list`, `!tree`). Add your own as a package (`action.create`: made of other actions, or served by a
  capability; no code runs from a package) ([actions](docs/actions.md)).
- **Matrix**: any client can launch and approve actions from its command center, and follow them in a space's room. State events use the `me.organyzm.stroma.*` namespace (kept in 0.1; it may be renamed once before 1.0, with a migration).
- **SDK**: [`@matrix-stroma/sdk`](sdk) (TypeScript), to build front ends and scripts (typed calls, generated from the OpenAPI description and the action schemas) and to serve capabilities (`capability()`, `serve()`). Requests that need the person's own device go through their Matrix client (`commandRoom`).
- **Command line**: `stroma`: `init --homeserver … --owner …` (the installation, [install](docs/install.md)), `nodes`, `search`, `grant`, `can`, `enable`, `approvals`, `calls`, `call <any action>`, and next to the daemon `install` (a capability's manifest) and `rebuild` (what Postgres derives).
- **Widgets**: the "Tree" widget, the widgets of capabilities (`[widget]` in a manifest: shown where the capability is enabled), and `@matrix-stroma/widget-sdk` to write your own ([widgets](docs/widgets.md)).
- **MCP**: `/_stroma/mcp` (streamable HTTP, OAuth 2.1): one tool per action delegated to the agent, `call_action`,
  `list_actions`, reads of the delegated spaces (`get_tree`, `search_spaces`, `get_space`…), `get_call` to follow a held
  call ([agents and MCP](docs/mcp.md)).

## How it works

- Stroma is a Matrix **application service** (`@stroma`, exclusive namespace `@stroma_*`): it works with any homeserver that supports them. No fork, no patch, no homeserver module.
- **Postgres is the source of truth**: the tree, roles and a table of ancestors. Matrix is a projection: `@stroma` writes Stroma's own structure state events and copies `m.space.child` / `m.space.parent` so Element shows the tree; a reconciler corrects any drift. Rooms are created by `@stroma` (so no human holds the creator's unlimited power) or adopted from existing rooms.
- **One write path**: every action, Stroma's own, a capability's or one added as a package, goes through the same pipeline: catalog → input schema → kinds → authorization → gate (allow, deny or hold for approval) → executor → log and change feed.
- Permissions are evaluated from your model on the ancestors table; OpenFGA can evaluate the model instead. Matrix room membership is kept in sync with them, and only `@stroma` can change the structure (power levels).
- Stroma reads only the messages addressed to it, in command centers and Impulse rooms. Encrypted discussions work unchanged; the structure lives in state events, which are never encrypted.
- Transactions from the homeserver are idempotent: a replayed transaction does nothing twice.
- Automatic work is **flows of actions**: a trigger (a time, a cron, a role granted, a change made by hand in Matrix) and steps that are actions, run as `@stroma` through the same write path and logged. The default flows match the rooms with the tree, remind and expire approvals, and post news in Impulse; an owner adds, stops or starts flows with actions (`flow.create`, `flow.disable`, `flow.enable`). The setup, the kinds and the model are changed by actions too (`instance.setup`, `kinds.set`, `model.set` with `model.preview`), approved by an owner.
- Users from other homeservers are designed to hold roles like anyone else, with full Matrix IDs everywhere and their requests checked the same way, without trusting their server.

## Roadmap

| Step | Crate | What |
|---|---|---|
| 01 | repository | Workspace, CI, daemon skeleton (`/healthz`, configuration, structured logs). **Done.** |
| 03 | `stroma-graph`, `stroma-store`, `stroma-actions`, `stroma-matrix`, `stroma-api` | The tree: spaces, stable IDs, kinds, moves with preview, archive, projection onto Matrix, "Tree" widget, HTTP API v0. **Done: first usable deliverable** ([install](deploy/README.md), [events](docs/events.md), [API](docs/api.md)). |
| 04 | `stroma-authz` | The model, roles, inheritance, visibility, room membership ([authorization](docs/authz.md)). **Done.** |
| 05 | `stroma-requests` | Command centers, device checks, identities ([requests](docs/requests.md)). **Done.** |
| 06 | `stroma-approval` | Suspended actions and human approval ([approval](docs/approval.md)). **Done.** |
| 07 | `stroma-capabilities` | HTTP capabilities and accounts ([capabilities](docs/capabilities.md)). **Done.** |
| 08 | `widgets/sdk` | `@matrix-stroma/widget-sdk`, capabilities' widgets in their rooms, the Tree widget on it ([widgets](docs/widgets.md)). **Done.** |
| 09 | `sdk`, `stroma-cli` | The stable API `/_stroma/v1`, `@matrix-stroma/sdk` and the command line ([API](docs/api.md), [SDK](sdk)). **Done.** |
| 10 | `stroma-mcp` | MCP server, OAuth 2.1 for MCP clients, agents and delegations ([agents and MCP](docs/mcp.md)). **Done.** |
| 12 | publication | Public documentation ([docs](docs/README.md)), Acme tutorials, a cold install trial, reading delegations (`GET /delegations`, `stroma delegate`), the public repository, npm packages `@matrix-stroma/*`, the image `ghcr.io/organyzm/stroma` and version 0.1.0. **Done.** |
| 13 | `stroma-transfer`, remote nodes | Moving a space to another Stroma, spaces of another Stroma under yours ([transfer](docs/transfer.md), [remote](docs/remote.md)). **Done.** |
| 14 | `site/` | The site with real screenshots of Element Web ([organyzm.github.io/stroma](https://organyzm.github.io/stroma/)). **Done.** |
| 15 | `stroma-actions` | Every action a folder with its `!command`, three categories, packages of actions, dependencies ([actions](docs/actions.md)). **Done.** |
| 16 | `stroma-requests` | The command center and Impulse per person, the generic form (a thread of questions and polls), secrets by a one-time link ([requests](docs/requests.md)). **Done.** |
| 17 | `stroma-cli`, `stroma-daemon` | `stroma init` (one gesture of the administrator), the setup approved by an owner in Impulse, the default flows of actions ([install](docs/install.md)). **Done.** |

## Not yet

- Federation and encrypted rooms are designed for (no local assumption anywhere in the code) but not tested yet.
- Moving a space to another homeserver (a transfer of ownership, not a re-parenting).
- Exporting a space with its content.
- Native portable proofs, waiting for MSC4080 or MLS in Matrix.
- Flows with conditions or loops (a flow is a trigger and a list of actions), witnesses (level 2).
- Stroma creating the accounts of its agent namespace (`@stroma_agent_*`) itself: they are recognised, an operator
  creates them for now.

## Documentation

[`docs/`](docs/README.md): [introduction and concepts](docs/introduction.md), [installation](docs/install.md),
[tutorials](docs/tutorials/README.md), the model, requests, approval, capabilities, widgets, API, agents,
[security and its limits](docs/security.md) and [operations](docs/operations.md).

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python3 ci/check-deps.py     # stroma-graph and stroma-store stay independent
bash ci/check-ns.sh          # the event namespace is written only in stroma-graph/src/ns.rs
bash ci/npm-test.sh          # npm test in every package (widget SDK, SDK, examples)
```

Layout, dependency direction and the rules every crate follows: [`docs/architecture.md`](docs/architecture.md). Deviations from the original brief: [`docs/ECARTS.md`](docs/ECARTS.md).

## Contributing and security

Issues and pull requests are welcome: [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately, never in a
public issue: [SECURITY.md](SECURITY.md).

## License

- Server (daemon and crates): AGPL-3.0-or-later, see [`LICENSE-AGPL`](LICENSE-AGPL).
- TypeScript SDK, widget SDK, schemas and protocol definitions: Apache-2.0, see [`LICENSE-APACHE`](LICENSE-APACHE), so your capabilities and apps can use any license.
