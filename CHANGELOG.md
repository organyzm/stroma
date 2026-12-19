# Changelog

All notable changes to Stroma. Versions follow [semantic versioning](https://semver.org/); before 1.0, a minor version
may change formats, always with a migration and a note here.

## Unreleased

- **Account mandate** (oz-glia-mandataire): `[agents.mandate]` (`root_kind`, `places`, `default_on`, with `[agents]
  node_agent`): called from a private place of a person's own root (she alone there), the node's own agent acts for her
  with all her rights in every space she has access to; the model's waits for her own agreement at level `server` run
  at once; level `device`, someone else's wait, the actions never for an agent: unchanged; from any other place,
  nothing changes. New socle action `agent.mandate {node, on}` (the person herself; rows `mdt_…` of `delegations`, the
  latest one telling, never ordinary delegations; `mandate` in their view). `tools/list` (result `_meta`
  `stroma/mandate`), `whoami`, the MCP reads follow it. No migration. Tests `stroma-daemon` (`tests/mcp.rs`).

- **Levels of agreement, always allow here, questions in the outside service** (oz-confirmations): a held call has a
  level (`held_calls.level`, migration 0026): `device` (as before, rule R3) or `server` (`approvals.<a>.confirm:
  server` of the model or a manifest: the person's session decides, from an application without a verified device or
  a linked channel); device-only actions always `device`. `approval.decide` takes `always` (an agreement given for
  good, `standing_approvals`: person × action × space and below it down to a barrier, level `server` only);
  `approval.forget {id}`; `GET /approvals/always[?node=]`; `level` in `GET /approvals`; `Access::reach`.
  `[approval] agent_enters` / `agent_role`: the node's own agent enters a person's own spaces of those kinds without
  her device. Channels: a call held for a linked person is put to her in private (« Réponds « oui » ou « non » (ou
  👍 / 👎) »; level `device`: where to decide, her answer refused), a message with buttons (poll, `<EVENT_NS>.choices`)
  becomes « Réponds « A », « B » ou « C » » (`channel_asks`); `[channels] asks`, `approvals_page`,
  `answer_window_secs`, `held_pointers`, `[channels.labels]`; `Adapter::direct_id`, `Adapter::message_key`
  (Signal: the timestamp). Tests `stroma-actions`, `stroma-approval`, `stroma-requests`, `stroma-channels`
  (`tests/trunk.rs`), bench APPROVAL, CHANNELS.

- **Presence in the outside service, and a person's own space of a channel kept whole** (oz-signal-presence): a read
  receipt for each message the connector takes in and "writing…" while the node's agent answers (renewed every 8 s,
  stopped at its answer, `typing_max_secs` at most): `Adapter::typing` / `Adapter::read`, sheet fields `typing` and
  `read_receipts` (Signal: `sendTyping`, `sendReceipt` read; Discord: trigger typing; fake: both), `[channels] typing`,
  `typing_max_secs`, `read_receipts`. `[channels.private_space] backfill` (default true): at start, people linked
  before their own space of a channel existed get it, once (`GraphQueries::ever_owned_of_kind`), with a word in
  private (`space_ready`, `space_ready_no_agent`). `[channels] private_mirror` (default true): what a person writes
  from an application in her own space of a channel goes back to her private conversation, prefixed (`from_app`), no
  loop. No migration. Tests `stroma-channels` (`tests/trunk.rs`, `signal.rs`), bench CHANNELS K11, K12.
- **Channels for a person's own use** (oz-mon-compte, Organyzm's My account): `[channels] link_private_only` (linking
  in a group answered by a word to write in private, no link sent; `!lier`, `lier`, `!link`, `link` all link in
  private); the connector speaks the person's own language once she is linked (`language_account_data`,
  `language_key`), else her command's; `[[channels.accounts]] private_kind` (each account its own kind of a person's
  own space) and `words`; `[channels.private_space]`: at a linking, her own space of the channel made by her under her
  own node of `parent_kind` (made too when she has none), its agent let in where the parent's is, reused when she
  links again, then a welcome (`welcome` / `welcome_no_agent`); `[channels.texts]` replaces any sentence;
  `app_name`. `Adapter::word` (Signal: "Signal number", "group"; Discord: "Discord account", "channel"). No migration.
  Tests `stroma-channels` (`tests/trunk.rs`, `commands.rs`), `stroma-daemon` `channels.rs`.
- **What an agent may ask for a person, on a space, and the deployment's documents, over MCP** (oz-stroma-29,
  Organyzm's Glia with every action of the app): `tools/list` takes `on_behalf_of` and `node` (params or `_meta`
  `stroma/…`) and lists the actions she may ask there (the model's permission on each space the action names, any
  kind for a `kind` field, enough to propose counts; its kinds; a capability enabled there), each tool with
  `_meta` (`stroma/action`, `label`, `category`, `executor`, `mutates`); `Pipeline::authorized`,
  `Authorizer::may_offer` (default: not refused; `Authz`: the permissions only). `[[mcp.resources]]`
  (uri, name, description, mime_type, path): `resources/list` and `resources/read`. Reads (`get_space`, `get_tree`…)
  under presence, without a delegation, on a space the agent may view by its own role. A device-only action asked by
  an agent for a person is held for her confirmation from her own device (as from a session), or for the model's own
  wait when it has one (decided from a verified device), instead of denied.
  `list_actions` gives `label`, `category`, `executor`, `kinds`. No migration. Tests `tests/mcp.rs`,
  `stroma-requests` `gate.rs`.
- **An agent present by its own role acts there without a delegation** (oz-stroma-28, Organyzm's Glia as a switch in
  the Capabilities, on by default): `[agents] present_acts = ["memory.write", "ai.*", …]` (names or `prefix.*`, never
  `*`; empty by default: nothing changes). An agent holding a role on a space runs those actions there for the person
  it names in `on_behalf_of` without her delegation, when **both** she (the Authorizer) and the agent itself (its own
  roles, `Actor::agent`) may, on every node the call names; anything else, without a delegation, is held for her
  (`by: self`) instead of denied; `get_call` and `whoami` follow (`present_acts`). Taking the agent's role back
  switches it off. `DelegationGate::with_presence`, `Tools::with_presence`. No migration. Tests `config.rs`,
  `tests/mcp.rs`.
- **An OAuth capability loads before its provider's application exists** (Organyzm's Notion and GitHub in production,
  no OAuth application yet): a manifest with `[oauth]` and no `[capabilities.services.oauth]` is no longer a
  configuration error; the daemon warns at start, its actions are served, and `POST /accounts/{capability}/connect`
  answers `503 oauth_not_configured` (a client says the connection is not set up on this server). Test `config.rs`.

- **One term: capability** (oz-stroma-25): the actions that enable, disable and copy a capability are
  `capability.enable`, `capability.disable` and `capability.copy` again; `action.enable`/`action.disable`/`action.copy`
  stay accepted as former names (`former_ids`, `stroma_actions::RENAMED`), the journal records the new name. The
  SDK's `ActionInputs` keys follow (`client.capabilities` unchanged). No migration.
- **The tree says each node's visibility** (oz-stroma-24, Organyzm's menu ranges the public spaces apart): every
  entry of `GET /tree` carries `visibility`, the one set on the node itself (`space.set_visibility`; the model's
  default when none was set), not what it draws from its ancestors. `Access::visibilities` (a default that gives none,
  for the access ports of tests). Test `wiring.rs`.
- **A space never shared lets in its own agent** (oz-stroma-22, Organyzm's Glia in each own space): `[agents]
  node_agent = "@glia-{key}:example.org"` names each node's own agent account (`{key}`: the node's key); a `role.grant`
  to that account on a node of a kind `share: false` is no longer refused (still by someone who may grant there). No
  one else, no invitation, no other node's agent; unset, nothing changes.
- **The caller's own account first, copying an installation** (oz-stroma-23, for Organyzm's AI of a person's
  account): a manifest's `account = "user_or_space"` sends the caller's own account (`account.connect`) with **her own
  settings** when she has one and the call names no instance, else the space's (`account_of` in the call's body says
  which). `account.connect` takes `settings` (not secret, readable back by her alone in `GET /accounts`; migration
  `0024_account_settings`). **New actions** `account.disconnect {capability}` (one's own account taken away) and
  `action.copy {node, capability, instance?, to}` (`manage` on both: the same installation on another space, its space
  account opened and sealed again for it by Stroma, never through the client). Tests `tests/accounts.rs`.
- **`stroma place`** (oz-stroma-22): the operator ranges existing spaces under a new parent (and renames them), even
  of a kind `move: false`, after a model changed where that kind lives (Organyzm's own spaces, once roots, now under
  their organisation); a dry run by default, one transaction and journal entries per space, nothing written when
  played again (`stroma_graph::operator`, docs/operations.md).
- **Barriers: a kind that stops what is held above it** (stroma-19): `inherit: false` of a kind makes its nodes
  worth only the roles given on them and below them — no role, right or visibility from above (an organisation's
  owners see nothing of a person's own space under it), a barrier keeps an owner like a root, and its people are not
  members of the organisation. Evaluated everywhere rights are (Postgres, OpenFGA tuples: `ancestor` stops at a
  barrier, which gets its own `insider` tuples; rooms; the tree one reads; previews). **New action
  `member.remove {node, user}`** (`!remove`, permission `manage`): every role of a person in a space and below it,
  barriers included, to remove someone from an organisation. **`one_per_person: true`** of a kind: one node of it per
  person under a parent (one own space per organisation). Model tests `models/barrier.tests.yaml`; AUTHZ series
  H1-H6 on the bench (kinds `myspace` and `private` added to the bench's model).
- **A screen per action, Stroma in plain words, the story for organisations** (stroma-18): the **Actions** widget
  becomes one app where every main and expert action of the socle has **its own screen**
  (`actions/stroma/<id>/widget/screen.js`, served at `/_stroma/v0/widgets/action/screens/<id>.js`): a space is picked
  in the tree, a person among the people of a space, a role or a visibility as buttons, and a recap says in words what
  will happen before the button named by its verb; approvals waiting for you with Approve/Reject; flows with
  Start/Stop; Stroma's own identity (fonts served by the daemon). Actions without a screen keep the generic form.
  **Stroma's messages** (command center, Impulse, the journal line of a space's room, access requests) say the
  action's `label` and its `done` sentence (new optional fields of `action.toml`), name spaces and people (display
  names, new `MatrixApi::display_name`), and never show raw JSON nor a call's ID, kept in the event's metadata
  (`response.v1` now also gives `changes` and `trust`). A held call's reason names who is asked ("needs an approval
  from Lea"). New read `space.people` (`!people`). README rewritten for the people who run an organisation; the
  developer material is in `docs/developers.md`; `docs/introduction.md` rewritten; the site tells Acme Studio's year
  with Stroma. **Fix**: a room being created when the daemon stops is attached before it exits, so the projection
  no longer creates it a second time on replay (the GRAPH series' G11b, red one night).
- **Installation in one gesture, then the setup in Element** (stroma-17): `stroma init --homeserver … --owner …`
  generates the secrets, the registration, `stroma.toml` (`[setup] owners`) and `compose.yaml`, adds the registration to
  Synapse (`--synapse`, a backup copy first) or prints the admin-room message for the Conduit family. At the first start
  Stroma opens each owner's command center and Impulse, asks them to verify its device, and asks in a thread of Impulse
  the organisation's name and its kinds (a poll), with the list of actions for information; the setup
  (`instance.setup`, an action made of actions: `kinds.set`, `flow.enable`, `space.create`, `role.grant`,
  `instance.done`) waits for one owner (`by: owners`, a poll; the others read "Approved by …"). An instance already
  configured skips it. **Default flows of actions** (`models/flows/`, format `stroma.flow.v1` with `trigger` and
  `steps`): `stroma/default/reconcile` (start, interval, nightly cron, a structure changed by hand),
  `stroma/default/news` (a role given), next to the approval flows (`stroma/default/approval`, `stroma/default/setup`),
  run as `@stroma`. New actions `flow.list`, `flow.create` (approved by an owner), `flow.enable`/`flow.disable`,
  `kinds.set`, `model.preview`, `model.set` (approved; applied at the next start), `matrix.reconcile`,
  `person.notify`; composed steps may use `for_each`. `stroma owner` gives the owner role back (rescue). Migration
  `0023_instance`. See `docs/install.md`, `docs/actions.md`, `docs/operations.md`.
- **The command center and Impulse** (stroma-16): each person has two encrypted rooms with Stroma's device, opened when
  they get a role (or from a direct message to `@stroma`, which answers with the link): the **command center**, where
  every action starts (`!create`…; `!adopt` too), with the Tree, **Actions** (the generic form) and the capabilities'
  and received actions' widgets; **Impulse**, where the approvals asked of them arrive, each followed by a poll, and
  their news (a role received). The unencrypted direct message with `@stroma` no longer runs anything (D13 reversed,
  `!secure` gone): it points to the command center. A command that misses fields opens its **form**: a thread of
  questions (polls for the choices), a recap confirmed by a reply or its poll; a **secret** is typed on a one-time page
  `/_stroma/secret/<token>` (10 minutes, once), never in a message; a package for `action.create`/`update` is a zip
  or files sent in the thread. The rooms of spaces keep the Tree only (no capability widget pinned there). Messages of
  the device handled one task per message, one at a time per room (a large `!tree` no longer holds its sync).
  `[requests] room_name` now defaults to "Command center", new `impulse_name` ("Impulse"). `GET /actions` gives each
  action's `targets` and `widget`. Migration `0022_impulse`. See `docs/requests.md`, `docs/widgets.md`.
  Stroma's device asks a person's keys before it accepts their verification (a device that signed in after their
  command center was made could not read Stroma's emojis).
- **Everything is an action** (stroma-15): every action is a folder `actions/<namespace>/<id>/` (`action.toml`, its input
  schema, a static widget), Stroma's own in `actions/stroma/`; each has a `!command` (unique: `!create`, `!move`,
  `!grant`…), a category (main: `!help`; expert: `!help expert`; internal), its dependencies. Reading is an action
  (`!view`, `!list`, `!tree`, `!help`), not journaled when it goes through. Actions made of actions (executor
  `actions`, each step checked for who launched it, journaled under it). `action.create`/`action.update`/`action.revoke`
  add an action from a package (`POST /_stroma/v1/action-packages`; no code runs from a package), served by a capability
  or made of other actions; its widget on `[widgets] origin`. `capability.enable`/`disable` are now `action.enable`/
  `disable` (the former names still work). `capability.toml` may give its actions `command`, `aliases`, `args`,
  `category`. Migration `0021_received_actions`. See `docs/actions.md`.
- **Example**: `examples/capabilities/mcp-client`, the tools of a remote MCP server (Streamable HTTP) as a capability:
  one generic service (Python, standard library only), a fiche per server (manifest with `<name>.read` private and never
  held, `<name>.write` held for the person when her agent asks, `<name>.tools`; `mcp.toml` with the frozen list of its
  tools, class and fingerprint); a tool new or changed on the server is not exposed until an administrator accepts its
  fingerprint in the installation's settings. Bench: an overlay's capability may connect accounts by OAuth
  (`[capability.oauth]` of its `config/capabilities.toml`).
- **API**: `POST /_stroma/v1/can` `{checks: [{permission, node}]}`: several checks for the signed-in person in one
  request (at most 100, the answers in order; a space unknown or hidden answers `code: not_found`); SDK `canMany`
  (D121: one `GET /can` per gesture ran a small deployment's database pool dry).
- **Fixed**: deciding what a person sees (`visible`: `GET /can`, `/nodes`, `/tree`, `/search`) took a second database
  connection while holding one: a few requests at once on a small pool waited for each other until `503 pool timed
  out`. The roles and visibilities are read first.
- **Capabilities**: the bounded token of a call the person sent from her own device carries that proof to the
  sub-calls of the manifest's `calls` (`Proof::Carried`, journaled with the call, `actor.through`): device-only actions
  a capability declared run in the same gesture. Never an agent's call, never a decision nor a vouch, never more than
  her rights (D123).
- **Fixed**: Stroma's device sends one message at a time. Command rooms rotate their Megolm session at every message;
  two messages sent at once in the same room (an answer to a request and an approval flow's message) made
  matrix-sdk-crypto panic ("Session expired"), which ended the approval worker: no solicitation, reminder, expiry nor
  outcome message after that until the daemon restarted. A pass of the approval worker or of the capabilities relay
  that panics is now logged and the next pass runs.
- **Transfer** (stroma-13): a branch moved to another Stroma. `stroma export` (an owner's branch, a signed package
  `stroma.package.v1`, the branch frozen), `stroma import` of the package (signature and trusted key checked, then the
  import path: same keys, new rooms naming their predecessor), `stroma transfer receipt|close` (tombstones in the old
  rooms), `rollback` within `[transfer] retention_days`, `purge` after it. Capabilities carry their own data with
  `transfer = true` (`/transfer/export`, `/transfer/import`). Migration `0019` (`transfers`, `transfer_history`,
  `node_predecessors`); `stroma.import.v1` nodes may name a `predecessor` room. Docs: [transfer.md](docs/transfer.md).
- **Bench**: a second server (`bench/stroma2.conf`), federated with the Stroma bench only
  (`STROMA_FEDERATION_PEERS`), and the TRANSFER series.
- **Remote nodes** (stroma-13 part B): a node whose parent is held by another Stroma. `stroma remote servers` (the
  servers of an organisation, by an owner of its root, published in its room), `stroma remote offer` (the parent's
  half, by an owner of the parent, signed), `stroma remote accept` (the child's half: a new node, or one moved, written
  once the parent confirmed; statuses `done`, `refused`, `refused_by_parent`, `parent_unreachable`, `child_failed`),
  `list`, `unlink`, `sync`. The daemon serves `POST /_stroma/remote/v1/roles` and `/confirm` (signed requests) and asks
  each remote parent every `[remote] refresh_secs` for the roles that come down, applied on the child, withdrawn past
  `stale_after_secs` or when the parent refuses. Migration `0020` (`remote_servers`, `remote_links`). Docs:
  [remote.md](docs/remote.md). Bench: the REMOTE series (two servers).

- **Bench**: a developer's model, tests and settings on the bench without copying it (`bench/run.sh --overlay`), and the
  MODEL series that plays a model's tests on the live daemon (Postgres through `GET /can`, OpenFGA asked directly,
  actions through the write path); `--deploy --reset` install once.
- **Bench**: an overlay may also bring the developer's capabilities and services (`compose.overlay.yaml`,
  `config/capabilities.toml`: signing secrets, manifests and service entries; a bench capability of the same name gives
  way), install hooks (`hooks/before-up.sh`, `hooks/after-up.sh`) and series of its own (`--series <name>`).
- **Kinds**: `creator: <role>`, the role given on a new node to who creates it when she holds none given there (a
  member who may create a project runs it and sees it below a private parent; oz-stroma-06).
- **Bench**: a developer's web client in the overlay (`site/`), served at `https://app.<domain>` (compose service
  `site`), for the developer's own browser series (Organyzm's app on Stroma).
- **Bench**: a developer's series drives a person's verified device step by step (the encrypted client's mode `device`:
  structured requests sent from the device, replies to Stroma's solicitations).
- **Bench**: a person's own device for setups and a developer's series (`bench/series/devices.py`: held calls approved,
  structured requests sent from her verified device); the MODEL series confirms from the asker's device the setup calls
  a model keeps for devices (oz-stroma-07).

## 0.1.0 (2026-12-08)

The first public release.

### The daemon (`ghcr.io/organyzm/stroma:0.1.0`, AGPL-3.0-or-later)

- **The tree of spaces** (`stroma-graph`): kinds, stable IDs, moves with a preview, several parents, archive, import of
  existing rooms, stored in Postgres and projected onto Matrix spaces by the application service `@stroma` (no device);
  a reconciler corrects drift.
- **One write path** for every action, built-in or a capability's: catalog, input schema, kinds, the model's
  Authorizer, Gates (device, delegation, capability, approval), executor, journal (refused calls too).
- **Authorization model** in YAML (`stroma/default`, extensible): roles inherited down the tree or held `here` only,
  visibility (`private`, `internal`, `public`), device-only actions, entries (`joins:`, `member.join`), kinds
  (`members`, `unique`, `archive`, `move`, `create`, `share`, `redact`, `capabilities`), evaluated on Postgres or by
  OpenFGA (compiled model, tuples writer, nightly comparison); room membership follows roles (`space.join` on demand).
- **Requests the server cannot forge**: each person's encrypted command room with Stroma's device (MSC4190), checked by
  rule R3; identities verified by emojis on `/_stroma/verify`, by a vouch, or pinned on first use (`tofu`).
- **Human approval**: held calls, flows (`stroma.flow.v1`), reminders and deadlines, decisions from a verified device,
  proposals (`ask`) that run with the approver's authority.
- **Capabilities**: HTTP services in any language with a manifest; signed calls, sealed accounts (OAuth or secrets),
  webhooks, widgets in rooms, a second target (`node[:permission]`) and private outputs.
- **Invitations by e-mail** (`member.invite`, `member.accept`, `member.invite_resend`, `member.invite_revoke`) sent through
  a capability; `space.describe` (the room's topic).
- **Agents through MCP** (`/_stroma/mcp`, OAuth 2.1 with PKCE, token exchange of a Matrix OpenID token): delegations sent
  from the person's device, every call authorized as the person; `GET /delegations`.
- **HTTP API** `/_stroma/v1` (OpenAPI description in `docs/openapi-v1.json`), the `stroma` command line, the "Tree"
  widget.

### TypeScript (Apache-2.0)

- `@matrix-stroma/sdk` 0.1.0: sign in (MAS, or an OpenID token of any homeserver), typed calls of the API and of every
  action, requests from the person's device (`withDevice`, `commandRoom`), delegations, capabilities with
  `capability()` and `serve()`, the `stroma-sdk` command (manifests, types of a running catalog).
- `@matrix-stroma/widget-sdk` 0.1.0: a widget's identity, rights and calls inside a Matrix client.

### Known limits

Federation and encrypted rooms are designed for but not tested; no independent security review; the event namespace
`me.organyzm.stroma` may be renamed once before 1.0. See [docs/security.md](docs/security.md) and the README's "Not yet".
