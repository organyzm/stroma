# Deviations from the brief (ECARTS)

The brief received on 2026-12-04 ("Stroma: a core for third parties", README v5) was challenged
before any code. Each line: what changed, why, and where it is decided.

## Plan-level (2026-12-07, before stroma-01)

1. **No masquerading.** An application service only acts for accounts in its exclusive namespace;
   it cannot act as `@alice`. A `@stroma` account creates and administers rooms and is a member
   (room v12 gives the creator unlimited power: it must be `@stroma`). "Zero bot" becomes a
   **discreet bot**: hidden by the Organyzm app, visible in Element.
2. **Element cannot sign a Stroma action with its device key.** v1 requests are encrypted messages
   in a **command room** (person ↔ Stroma), checked by rule R3; device signatures come later with a
   Stroma client. Stroma must be a recipient of the command ("without decrypting" was wrong).
3. **Privacy.** `@stroma` has no device in the rooms of spaces, so it never receives their keys.
   Only the command room is encrypted for it.
4. **No Synapse module in v0.** Correctness relies on power levels (only `@stroma` writes
   structure); a module is an option (stroma-gardien).
5. **Structure.** Stroma's own state events, written by `@stroma`; `m.space.child` copied for
   display in Element (several parents, nodes without rooms).
6. **Kinds** are the developer's vocabulary, not a fixed hierarchy.
7. **One source of truth: Postgres** (graph, roles, ancestors table). OpenFGA is optional and
   evaluates the model on flattened ancestor tuples; in-memory caches are derived.
8. **No batch token**: transactions are made idempotent (`txnId`).
9. **Added**: human approval, stable `slug~key` IDs, move preview, archive, visibility, per-user
   secrets and accounts, call log per space, several instances, `space.list`, identity
   `tofu | verified`, Organyzm as first client, publication.
10. **Order**: trust (requests) before capabilities; flows out of v0.
11. **Namespace**: `me.organyzm.stroma.*` in one constant (`EVENT_NS`), not `org.stroma.*`.
12. **Machine**: no Docker locally, bounded builds; bench on the VPS.

## Repository-level (stroma-01)

- **Capabilities are HTTP services**, declared by a manifest and called by Stroma's HTTP executor;
  `@matrix-stroma/sdk` helps serve them in TypeScript. The brief loaded TypeScript files into Stroma.
- **HTTP API is `/_stroma/v0`** (versioned from the first route), not `/_stroma/v1`.
- **Daemon configuration is TOML** (`deploy/stroma.example.toml`), not `stroma.config.ts`.
- **`stroma-store` depends on `stroma-graph`** (it implements the graph's store port); the rule
  "graph and store depend on no other stroma crate" is read as: graph depends on none, store only on
  graph. Checked by `ci/check-deps.py`.
- **No `stroma-core`**: the core is split into graph, store and actions.
- **Federation and encrypted rooms**: designed for, not tested (decision of 2026-12-07).

## Bench-level (stroma-02)

- **Stroma sees only the rooms it is invited to.** The registration has no room namespace, so a room
  created in Element reaches Stroma once `@stroma` is invited (the invite is the first event Stroma
  receives). The criterion "create a room in Element → transaction received" is played as "create a
  room and invite `@stroma`".
- **The inbox tables live in the daemon for now** (`stroma-daemon/src/inbox.rs`, created at startup
  with `IF NOT EXISTS`), not in `stroma-store` migrations, so that stroma-02 and stroma-03 do not
  edit the same crate; stroma-03 C moves them into a migration.
- **No web console on the bench yet**: reset and journal are commands (`bench/reset.sh`,
  `bench/journal.sh`).

## Graph, store and actions (stroma-03, parts A-B)

- **Keys are 6 characters** (30 bits), not 5 as in the README example of the brief: room for about
  a billion nodes per instance before collisions get frequent (a collision is retried). Parsing
  accepts 4 to 16 characters, so the length can grow without breaking identifiers.
- **Ancestors table with path counts** (one row per pair, with the number of paths) instead of one
  row per path: same lookups, a smaller table with several parents, exact removal by subtraction.
- **Migration `0007_calls`** (journal of action calls) added to the six listed in the fiche: every
  call is journaled, and a done call in the same transaction as its changes.
- **Outbox lock**: appends to the outbox are serialised until commit so that a subscriber's
  cursor never skips a change committed late (sequence numbers follow commit order).
- **`stroma-actions` does not depend on `stroma-store`**: it uses the store port of
  `stroma-graph`; the daemon wires `PgStore` in. Layering unchanged.
- **`encrypted` default**: true for `room: room` kinds and false for spaces when omitted (rules,
  "prévu sans test"); the shipped kind sets set `encrypted: false` explicitly (v0 rooms
  unencrypted, D13).
- **A move to the top level** (`to: null`) is only for a node with one parent whose kind may be a
  root; leaving one of several parents is `space.remove_parent`.

## Matrix, API and widget (stroma-03, parts C-F)

- **Invite level 50** in rooms created by `@stroma` (the spike said 100): moderators may invite people; `@stroma`
  still alone writes structure, removes people and redacts. The creator of a root is its moderator (50), and
  moderators of the nearest space stay moderators in the rooms below (a-trancher D23).
- **Rooms hang under the nearest *space***: a room-type node (a task's room) never holds children in Matrix, so
  the room of a subtask links to the nearest space above both.
- **`space.adopt`** is a tenth built-in action (input `room, name, kind, parent?`): adoption goes through the
  write path like everything else; the room must be one where `@stroma` was invited, and the caller needs
  level 50 in it. `AuthzRequest` carries the validated input for such non-node fields.
- **Widget in rooms and command rooms**: Element does not render widgets in a space's own view, so the Tree
  widget, added to every room `@stroma` creates (spaces included, for clients that show it), is reached in
  Element from the plain rooms and from the person's command room (a-trancher D24).
- **Command rooms are unencrypted in v0**: `@stroma` has no device (D4); Element creates an unencrypted direct
  message with a device-less account. Signed or encrypted requests come with stroma-05 (rule R3).
- **Commands accept French keywords** (`sous`, `racine`, `depuis`) besides the English ones, as in the fiche's
  example `!move dupont~… sous …`.
- **Membership on a move**: people of the new nearest space are invited; nobody is removed by a move in v0
  (removal follows leaving a space). Roles and their propagation are stroma-authz (04).
- **Reading the tree** (`/_stroma/v0/tree`, `!tree`) is open to every signed-in person in v0.
- **OpenID discovery** follows `.well-known/matrix/server` and port 8448, not SRV records; `[openid.servers]`
  overrides a server (the bench checks its own users on its private network).
- **Sessions of the API live in memory** (lost on restart; clients sign in again with a new OpenID token).
- **An orphan room is possible** if the daemon stops between creating a room and attaching it (one HTTP answer);
  replay creates another one. Reconciliation does not delete rooms.
- **TLS**: rustls with the ring provider (no aws-lc C build on small machines); ring has no post-quantum key
  exchange yet.

## Authorization (stroma-04)

- **Roles and visibility are tables of `stroma-store`** (migration `0010_authz`: `role_grants`, `node_visibility`,
  `authz_log`, `authz_cursors`, `authz_tuples`, `authz_meta`), written only by `stroma-authz` through
  `PgTx::conn`: one migration chain, and a role write takes the same root locks as graph writes and journals
  the call in the same transaction. `stroma-store` still depends on nothing but `stroma-graph`.
- **Role changes have their own log** (`authz_log`), not the outbox: the change format of `stroma-graph` is
  unchanged (the brief asked not to modify the graph). The tuples writer and the room worker read both, each
  at its own cursor (`tuples`, `rooms`); root owners come from a third outbox subscriber (`owners`).
- **OpenFGA decides only when it is up to date**: when the tuples writer has not seen every change yet (or
  without OpenFGA), the same rules are evaluated on Postgres; if OpenFGA refuses what Postgres permits, Postgres
  decides and a warning asks for `stroma authz compare`. Reasons always come from Postgres (OpenFGA gives no
  path).
- **`stroma-authz` sits above `stroma-matrix`** (layer 4; room membership is one of its outputs) and reaches
  the Matrix side and the API through a new `Access` port in `stroma-actions`; `stroma-cli` moved on top
  (layer 6) to read the daemon's configuration for `stroma authz compare`.
- **Actions added**: `role.grant`, `role.revoke`, `space.set_visibility` (executor `authz`, commands
  `!grant`, `!revoke`, `!visibility`); one role per person and node (a grant replaces it).
- **Visibility opens viewing only**; rooms stay `invite` (a-trancher D27). `internal` = members of the root.
- **Leaving a room removes no role** (D26); a person without a role invited by hand or joining a room
  @stroma created is removed (D29); `grant` is for owners in `stroma/default` (D28, as this README says).
- **Moderators (50) are the owners** (permission `moderate`), not "the creator of a root and the moderators of
  the nearest space" (v0, D23 kept for the level of `invite`).
- **The one-time import of v0 power levels** runs at start-up (`[authz] import_v0_levels`), not as a command.
- **Nightly comparison inside the daemon** (`[authz] compare_hour_utc`), not a host timer: nothing to install
  next to the daemon; `bench/systemd/` keeps a timer as an option for hosts that prefer one.
- **Model tests** are `models/default.tests.yaml`, run by `cargo test` over Postgres facts and in OpenFGA (CI
  starts OpenFGA with `docker run`: a service container cannot be given its `run` command), not `fga model
  test` (no extra tool to install).

## Requests from devices (stroma-05)

- **Stroma's device is `@stroma_device`**, an account of the exclusive namespace, not `@stroma`: `@stroma` stays
  device-less in the rooms of spaces (D4) and only the command rooms are encrypted for the device. Created with
  **MSC4190** (no login under MAS); matrix-sdk reaches the homeserver through a loopback proxy that adds the
  application service's identity assertion (`user_id`, `device_id`), since matrix-sdk cannot.
- **sqlx 0.9** (from 0.8): matrix-sdk's SQLite store and sqlx 0.8 cannot share one `libsqlite3-sys` (a `links`
  conflict even with SQLite off in sqlx). Dynamic SQL is wrapped in `AssertSqlSafe` (built from constants only).
- **Rule R3 decides, not the shield**: the message's verification state proves only which device sent it; the
  current device and identity (fetched again) decide. Decryption stays lax (`TrustRequirement::Untrusted`) so that
  a refused request gets an answer with its reason instead of silence.
- **A structured request is a member of an `m.room.message`** (`EVENT_NS.request.v1`), not an event type of its
  own: Element and other clients still show its text, and a client needs nothing new to send it.
- **Emojis only on the verification page**; QR (Stroma showing a code the person scans) is left for later (camera
  flow, no test client yet). The page signs in with a code of the Stroma host (HTTP Basic), never a Matrix token.
- **Device-only actions are a list of the model** (`device:`), enforced by a Gate around `OpenGate`, not by the
  Authorizer: `stroma/default` keeps only `member.vouch` there, so the unencrypted direct message, the API and the
  widget keep working (D13); the stricter list is recommended in `models/default.yaml` (a-trancher D30).
- **Journal lines in the space's room** are sent by `@stroma` (no device), so they skip rooms of encrypted kinds;
  `request_log` and `action_calls.actor_proof` keep everything.
- **Automatic room-key forwarding is off** in Stroma's device (matrix-sdk feature not enabled): keys reach it only
  by Olm from the sender; an operator may import exported keys on the page, and what they decrypt is refused.

## Human approval (stroma-06)

- **A decision is an action** (`approval.decide`, executor `core`, run by the pipeline itself), not a separate entry:
  it goes through the single write path, is journaled like any call (refusals too) and is device-only through the
  model's `device:` list. The core checks the invariants in `Pipeline::decide` whoever calls it.
- **Held calls live in the graph store's transactions** (`GraphTx`: `held_calls`, `held_log`,
  `held_solicitations`, migration 0012): the held call and its journal entry are written together.
- **A flow never decides, checked by the core**: the format has no decision step; a flow that names one (`decide`,
  outside the schema) is loaded anyway and handed to the core as `Decider::Flow`, always refused and recorded. The
  bench's test flow does exactly that.
- **Expiry is enforced by the core** (no decision after the deadline, `expire_due` on every pass) even if a flow has no
  `expire` step; a flow may cancel a wait, never expire it early.
- **An agent always waits** for an approval-listed action, even when its person holds `by` (an agent never
  approves, not even implicitly). Agents are declared in the configuration (`[agents] users`) until stroma-mcp (10)
  registers them with delegations (a-trancher D35).
- **The approver must have a verified identity**, not only a pinned one (`tofu`), as for `member.vouch` (D36).
- **Delays are parameters** of the flow (`remind_after`, `expire_after`), overridable by the configuration and per
  action in the model (`params`); the bench uses seconds for `space.rename` to see the reminder and the expiry.
- **Witnesses (level 2) are not done**: the solicitation already reaches each approver's own encrypted room.
- **Answers in a command room are cut at 24 KB** (found by the bench: `tree` for a person who sees thousands of
  spaces made an encrypted event over the homeserver's 64 KiB, and no answer came); the HTML is dropped then.

## Capabilities (stroma-07)

- **Manifests are files the daemon loads** (`[[capabilities.services]] manifest`, `capability.toml`), not fetched from the
  endpoint: the operator decides which actions exist; the endpoint and its signing secret sit next to it in the
  configuration. Changing a manifest restarts the daemon.
- **Signature by a shared secret per capability** (HMAC-SHA256, `Stroma-Signature: t=…,v1=…`, 5-minute window), not an
  asymmetric key: a few lines in any language, and each capability verifies with its own secret. The same header signs
  webhooks.
- **The model's approval wins over the manifest's** for an action both name (a-trancher D39).
- **"Not enabled here" is a Gate decision** (`CapabilityGate` around the daemon's Gate): a call outside every enabled space
  is denied before any approval is asked, never held then failed (D40).
- **Secrets are write-only fields** (`writeOnly` in the action schemas): the journal records `[secret]`, an action carrying
  them is denied rather than held (a held call keeps its input), and a Matrix message carrying them is refused, in the
  direct message and in the encrypted command room (it would stay in the room's history): accounts are set through the
  API (D40).
- **Accounts are sealed in Postgres** (ChaCha20-Poly1305, `[capabilities] secrets_key`, bound to their row; migration
  `0013_capabilities`), opened only to be sent in the call. No external vault in v0.
- **Per-user accounts by OAuth** use the authorization-code flow behind a trait (`OAuthProvider`); without `[oauth]`, a
  person sets their own with `account.connect` (an API key). Tokens are not refreshed yet (the provider's refresh token
  is kept sealed).
- **The bounded token** of a call back is an API session of the person, limited to the manifest's `calls` and
  `token_ttl_secs`. It first never carried the device proof (device-only actions out of reach); since D123
  (oz-stroma-correctifs-1, Julien 2026-12-09) a call the person sent from her own device carries that proof to its
  sub-calls (`Proof::Carried`): Organyzm's transfer gives roles (device-only there) in one gesture. Never an agent's
  call, never for a decision or a vouch, never more than her rights.
- **Webhooks are at least once**, per capability cursor of the change feed; a failing endpoint holds its own cursor only.
- **The bench's OAuth provider is fake** (`bench/capabilities/echo`, the same service as the test capability), reached on the
  loopback by the series: a person testing by hand in a browser cannot complete it (D41).

## Widgets (stroma-08)

- **A capability's widget is served by the capability, on its own origin** (`[widget] url` of the manifest, relative to the
  service's `public_url`), never on Stroma's: third-party code never runs next to the Tree widget's session. The API
  answers CORS for those origins only (plus `[api] cors_origins`); the widget SDK is served to any origin (D56).
- **One widget per capability, not per instance**, in the room of every space where an instance holds (enabled there or
  above) and in every command room (D24) without a space; pinned at the top next to the Tree (three at most).
  `capability.enable`/`disable` publish a new change type, `node.capability_changed` (compatible addition to the change
  format), so the projection updates the subtree's rooms at once (D56).
- **The fiche says "confirmed by a verified device when the rule requires it"**: a device-only action (`device:`) asked
  from a session (widget, API) is **held until the person confirms from their own verified device** (Hold with
  `by: self` on the default flow, one hour), instead of being refused. Never for an agent, never for `approval.decide` and
  `member.vouch` (their executor needs the device itself), and refused when an approval would also be waited for (one
  wait at a time) (D57).
- **"Request access" is an action, `access.request`** (needs `view`): the holders of `grant` are told in their command rooms;
  nothing is granted by it, and there is no rate limit yet (D58).
- **Sign-in checks the expected account**: `login/openid` takes `user_id` (the widget's `$matrix_user_id`) and refuses a token
  of another account (`openid_mismatch`).
- **The widget SDK is plain JavaScript** (one ES module with `.d.ts` types, no build), so any capability, in any language,
  can import it from Stroma; the Tree widget's former `widget-api.js` moved into it (Apache-2.0, it was written by stroma-03).
- **The WIDGETS series drives the widgets in headless Chromium inside a minimal client page** that embeds them exactly as
  Element does (template variables, `parentUrl`, capabilities, `get_openid`), on the operations machine; Element's own
  screens (sign-in by MAS, device prompts) are checked by hand (D59).
- **Element X** (mobile) shows few widgets yet: Element Web and Desktop only, as the fiche foresaw.
- **Found at the bench**: `!tree` in the direct message of a person who sees many spaces made an event over 64 KiB (413,
  no answer): every notice of Stroma now stays under 48 KB (HTML dropped first, then the text cut) and `!tree` stops at
  a size budget, live spaces first. The send-email service joined the shared `traefik` network for its widget, where
  another bench answers to `mailpit`: the bench's Mailpit has a name of its own (`<name>-mailpit`).

## API, SDK and command line (stroma-09)

- **`/_stroma/v1` is `/_stroma/v0` stabilised, plus reads**: the same routes and answers, described with their shapes in
  `docs/openapi-v1.json` (served as `openapi.json`, a test keeps both equal), and `GET /version`, `GET /actions/{name}`,
  `GET /search`, `GET /approvals[/{id}]`, `GET /calls[/{id}]`. `/_stroma/v0` stays an alias of every route: the widgets'
  URLs already in rooms and the OAuth redirect URI registered with providers keep it (no migration of rooms, no provider
  to reconfigure). Capabilities get `/_stroma/v1` in `api.url` (a-trancher).
- **The journal of the API is the person's own** (`GET /calls`, migration `0014_calls_by_actor`): a space's journal (who
  did what there) waits for a node column in `action_calls`; the spaces' rooms already carry a journal line per request.
- **"Requests" of the fiche = one's calls and the approvals one may decide.** Deciding stays a device-only action: the SDK
  sends it from the person's own Matrix client (`commandRoom`, a structured request in the encrypted command room), and
  holds no Matrix keys itself; that path is unit-tested with a fake client, not at the bench (the REQUESTS and APPROVAL
  series test the command room).
- **The SDK is TypeScript run from its sources** (Node 22.18+ strips the types: no build in the repository or at the
  bench; `tsc` type-checks and writes `dist/` for publication at stroma-12). It extends the widget SDK's `Session`
  rather than a second client. Typed calls: generated from `docs/openapi-v1.json` and `schemas/actions`; a running
  Stroma's capabilities through `stroma-sdk types` (module augmentation).
- **Sign-in**: MAS for local accounts as the homeserver's compatibility login (password) or the OAuth 2.0 device grant
  (written, unit-tested, not at the bench: a person approves in a browser); any homeserver's Matrix token exchanged for an
  OpenID token Stroma checks against that server (decision 9: designed for, unit-tested with another server's name).
- **The second example is new** (`examples/capabilities/tickets`, TypeScript) rather than send-email rewritten: send-email
  stays the "any language, standard library only" example, tickets shows the SDK (a call back as the person, webhooks).
- **`stroma install` does not install at run time**: manifests are files the daemon loads (stroma-07); the command checks
  one, writes its signing secret and prints the configuration entry. Enabling it on a space is `stroma enable`.
- **`stroma rebuild` rebuilds what Postgres derives**: the ancestors table from the edges (new) and the OpenFGA tuples
  (as `stroma authz compare`); the Matrix projection is already rebuilt by the reconciler.
- **The README's Acme quickstart replayed at the bench** with the bench's kinds (Dupont Bakery a folder: there is no
  `client` kind) and without `visibility: internal` (`space.set_visibility` is device-only in the bench's model): Tom then
  loses his rights on the moved Homepage (with Acme internal, he would still see it, as the README now says).

## Import of an existing graph (oz-stroma-01, Organyzm on Stroma)

- **An import is not an action of the catalog**: `stroma import` runs next to the daemon (an operator's command, like
  `stroma rebuild`), checks the whole file first, writes one transaction per root, and journals each as `graph.import`
  by the operator (Stroma's account unless `--as`). Nobody can call it through the API: it writes rooms' origins and
  roles nobody holds yet.
- **"Adoption as creator" is the import, not `space.adopt`**: a room whose `m.room.create` Stroma's account sent is
  imported `created` (oz-stroma-00: in Organyzm's rooms nobody has the level 50 `space.adopt` needs).
- **In a room Stroma created, `users` of the power levels is the model's** (D69): moderators at 50, nobody else; the
  projection and the reconciliation rewrite it (before, they kept it as it was, so an imported room kept its people
  at 100).
- **Aliases** (D46): former identifiers resolve their node after its key and `slug~key`, everywhere a node is named;
  the pipeline rewrites them into `slug~key` before the schemas (which keep the key's pattern) and the journal.
- **A node already in Stroma is never modified by an import**: differences are reported; the structure changes through
  `space.*` actions.
- **Stroma's device says once why it cannot start** when its crypto store belongs to another account (a changed sender
  or device localpart): an error at start-up, no retry loop, `!secure` gives the reason.
- **The Organyzm-on-Stroma bench runs Stroma as a MAS account** (`@organyzm`, as in production; `STROMA_SENDER`,
  `STROMA_SENDER_MAS` in `bench/oz-stroma.conf`); the Stroma bench keeps `@stroma`.

## Agents and MCP (stroma-10)

- **An agent acts with the person's rights, checked at every call**: its calls carry `Actor { user: the person, kind: agent,
  agent: its own account }`; the Authorizer judges the person (a delegation never exceeds their rights, and rights lost are
  lost for the agent), the delegation Gate (outermost) judges the delegation. At grant time the model only asks `delegate`
  on the node (no action-by-action check: the check at every call is the guarantee).
- **A delegation is one node and below**, actions (names, `prefix.*`, `*`) and a deadline (30 days by default, 366 at most);
  several delegations for several nodes. `delegation.grant` is device-only; `delegation.revoke` is not (withdrawing never
  needs a device).
- **Outside the delegations, the call waits for the person** (`by: self`, default flow and delay) instead of being refused;
  denied when the model would also make it wait for someone else (one wait at a time, as D57). Without any live delegation
  (none, revoked, expired) the agent's calls are refused.
- **Agents' accounts**: `@<prefix>agent_*` are recognised but Stroma does not create them yet (an operator does); any account
  may declare itself an agent (`agent.register`, irreversible for approvals until `agent.unregister`); delegations go to agent
  accounts only. `[agents] users` stays as a fallback, logged at start-up. Any account may get an MCP token: it acts only for
  the people who delegated to it.
- **Never through an agent**: `account.*` and every action with a write-only field, `approval.decide`, `member.vouch`,
  `delegation.*`, `agent.*` (absent from the tools, denied by the Gate, refused in a grant). The callbacks of a capability
  called by an agent stay the agent's (the delegation must cover them: the bench delegates `space.create` with `tickets.*`).
- **Stroma is the authorization server of its MCP tokens** (bound to `/_stroma/mcp`, never Matrix tokens passed through):
  MAS proves local accounts (Stroma a static client of MAS, the MAS token revoked at once), any homeserver through its SSO and
  an OpenID check (not tested across servers, decision 9), and the token exchange (RFC 8693) of a Matrix OpenID token for
  agents without a browser. Access tokens live in memory (one hour), refresh tokens in Postgres (hashed, rotated). No Client
  ID Metadata Documents yet (dynamic registration only).
- **MCP transport**: JSON answers only (no server-sent events, `GET` 405), protocol versions 2025-11-25, 2025-06-18 and
  2025-03-26. Tools: one per delegated action, `call_action`/`preview_action`/`list_actions`, reads of the delegated spaces
  generated from the OpenAPI description, `get_call`/`list_calls` (the agent's own calls), `whoami`; no approvals tool (the
  README's `list_approvals` dropped: an agent never sees what to decide).
- **The MCP series drives a scripted MCP client** (Python, no model, no paid key) through Traefik as a remote client would,
  MAS's sign-in pages included; Bob's device is the REQUESTS series' node client (mode `mcp`), which stops at each phase.
- **Found at the bench**: an agent's decision sent from its own command room (Eve, the APPROVAL series) was denied by the
  delegation Gate before the core could record the refusal in the call's history: such a decision goes on to the core,
  which refuses it and records it (through MCP it stays denied by the Gate). The reason of a refusal took an older,
  expired delegation for the cause after a revocation (second run of the MCP series): the delegation that ended last
  says why.

## Publication, part A (stroma-12)

- **Documentation**: plain Markdown under `docs/` (an index, `docs/README.md`), no site generator (none was installed and
  none is needed to read it on a forge); the existing technical pages are kept and linked, the README's concepts moved to
  `introduction.md`, `deploy/README.md` points to `install.md`. New: introduction, installation guide, five Acme
  tutorials, security and its limits, operations, the cold install trial.
- **Tutorials use the `organyzm` kind set** (organization, folder, project, deliverable, task) shipped with Stroma; the
  README's `client` kind stays an illustration of a model of one's own.
- **`@matrix-stroma/sdk` was built from the repository** until part B published it: `file:` dependency on `sdk/` after
  `npm run build`.
- **`GET /_stroma/v1/delegations`** answers `{given, received}` for the signed-in account (live ones, `all=true` for the
  ended ones too), served by stroma-mcp under the API's prefixes whenever delegations exist (with or without the MCP
  server); `delegations.list/grant/revoke` in the SDK (`grant` from the device when one is given, else through the
  API), `stroma delegate` in the command line.
- **The cold install trial** ran on the bench server in a throwaway compose project with loopback ports, not on a new
  machine (no spending); the device confirmation and approvals were left to the bench's scripted client. It found three
  defects of code (the SDK's bin through a link, the crypto store's volume ownership, `stroma install`'s names) and seven
  of documentation ([cold-install-trial.md](cold-install-trial.md)).
- **Not done in part A** (done in part B, below): the public repository, npm packages, public images, version 0.1.
  Still not done: the definitive namespace (`EVENT_NS`), Stroma creating its agent accounts, Client ID Metadata
  Documents.

## Publication of 0.1.0 (stroma-12, part B)

- **No domain, no definitive namespace**: `EVENT_NS` stays `me.organyzm.stroma` in 0.1 (a domain costs; it may be
  renamed once before 1.0, with a migration of state events).
- **npm scope `@matrix-stroma`**, not `@stroma` (taken on npm): `@matrix-stroma/sdk` and `@matrix-stroma/widget-sdk`.
  The Tree widget's package (`@matrix-stroma/widget-tree`) stays private: Stroma serves it.
- **The SDK depends on the widget SDK by path in the repository** (`file:../widgets/sdk`, so tests always run the code
  next to it); `ci/npm-publish.sh` publishes the widget SDK, then a staged copy of the built SDK whose dependency
  names the widget SDK's version (`^0.1.0`). Published from the maintainers' machine, without provenance (only a CI
  publication can attest it).
- **The image is `ghcr.io/organyzm/stroma`** (`0.1.0` and `latest`, linux/amd64), built from `deploy/Dockerfile` by
  the workflow `.github/workflows/release.yml` when a tag `v*` is pushed (the workflow's own token writes packages;
  the maintainers' GitHub App may not), not on the bench server.
- **The SDKs carry their own `LICENSE`** (a copy of `LICENSE-APACHE`) so that the npm packages hold their license.

## What an organisation needs (oz-stroma-02, Organyzm on Stroma)

- **Scope of a role** (`roles.<r>.scope: here`, D45): a model may narrow a role it extends to the node it is given on;
  the owner always holds below (every node keeps an owner). Evaluated by the engine and compiled into OpenFGA (no `from
  ancestor` branch); visibility still opens `view` to the members of the root.
- **Members of a kind** (`members: here`, D71): Stroma invites only the roles given on the node; the others whose role
  holds there belong (moderators keep their level, D69; nobody is removed) and enter on demand with **`space.join`**, which
  needs a role that holds there (visibility alone lets one see, not enter). `Audience` says who belongs (`members`) and,
  when not all of them, who is invited (`invited`).
- **Ask lower than run** (`approvals.<a>.ask`, `on`): the Authorizer answers `Propose` instead of refusing; a proposal
  never runs on the proposer's authority (the pipeline holds it itself when the Gate lets it through) and runs, once
  approved, with the approver's authority, checked again then; the journal keeps the proposer as the caller, the output
  says `authority` and `proposed_by`.
- **Entries** (`joins:`, `member.join`): a role taken by oneself on an internal or public space, at once (`open`) or on
  request (a proposal, approved by `by`, default grant); never the owner role, never by an agent; the role goes to the
  person who asked (the journal's caller), even when the call runs with the approver's authority.
- **Kinds that stay put**: `unique`, `archive: false`, `move: false` (also no parent added or removed) checked by the
  graph's rules (`unique_kind`, `kind_fixed`); `create: <permission>` asked on the parent by the Authorizer.
- **`[approval] identity = "tofu"`** (D42): a decision may come from an identity pinned on first use; a vouch
  (`member.vouch`) still needs a verified identity (a pin never becomes a verification). Answers to a request say
  "identity pinned on first use" rather than "verified device" in tofu mode.
- **A structured request in the unencrypted direct message is answered** (`EVENT_NS.response.v1`, code `unencrypted`,
  "send !secure"), never run; before, it was ignored without a word (oz-stroma-00 H2).
- **Not done in this chantier** (oz-stroma-02, listed in its report): invitations by e-mail (`member.invite` /
  `member.accept`), `capabilities:` of a kind enabled at creation, a capability's second target and private output,
  `space.describe`, the moderators' `redact` level.

## The rest of what an organisation needs (oz-stroma-02b, Organyzm on Stroma)

- **Invitations by e-mail** (`member.invite`, `member.accept`, `member.invite_resend`, `member.invite_revoke`; table
  `invitations`): the invitation keeps a fingerprint of the address, never the address, and the hash of a one-time link;
  the link goes out with the capability action `[invitations] send`, called through the write path as who invites (no
  e-mail code in the core). Gaps: the address stays in the journal (input of `member.invite`, `to` of the e-mail's call);
  `member.accept` checks the address against the fingerprint but Stroma does not know the addresses of Matrix accounts:
  the token (sent to that mailbox only) is the proof, the address a guard against a forwarded link used as is (D90).
  Without `[invitations]`, `member.invite` is refused (no link given to who invites).
- **Capabilities of a kind** (`capabilities:`): a feed subscriber (`kind-capabilities`) enables them, caught up before
  every capability call; a node's own row is never overwritten; nodes that existed before the subscriber started are
  not filled in (start `Now`).
- **`share: false`**: refusals in the Authorizer (roles to others, invitations, entries, visibility); visibility is still
  inherited from above, so a kind `share: false` alone is meant for roots (Organyzm's "My space"), not checked when such
  a node is moved under an open space (it has `move: false` in Organyzm's model). Since stroma-19, a kind
  `share: false` **and** `inherit: false` (a barrier) takes nothing from above, visibility included: it may sit under an
  organisation (see "stroma-19" below).
- **A capability's second target** (input type `node[:permission]`) and **private output** (`output = "private"`:
  not journaled, `{"private": true}` in rooms; never held: denied instead, D89).
- **`space.describe`** (`nodes.description`, `node.described`, `m.room.topic` of created rooms) and the kind's
  **`redact`** level in the power levels of created rooms.

## A developer's model on the bench (oz-stroma-03, Organyzm on Stroma)

- The bench takes a developer's model, tests and settings from another repository (`bench/run.sh --overlay`) rather
  than a copy of the bench in that repository: one bench tooling, two benches (bench/README.md). Settings are laid over
  the bench's template table by table (`config/stroma.patch.toml`), not a template of their own, so that the bench's
  names, secrets and capabilities stay the bench's.
- The tests of a developer's model run on the bench (MODEL series: Postgres through `GET /can`, OpenFGA asked
  directly, then actions through the write path) and not in this repository's CI: the model lives in the developer's
  repository; the harness of `crates/stroma-authz/tests/authz.rs` keeps `models/*.tests.yaml`. The file is a superset of
  that form (`kinds`, `criterion`, `actions`).
- `--deploy --reset` together copy, erase and install once (before: install on the old data, then reset).

## The site (stroma-14)

- The site's screenshots are of **Element Web** (1.12, the bench's), not Element X as first asked: Element X runs on
  phones and the machine that takes them has no phone or emulator; the screenshots are taken by a script driving a
  headless browser (`site/captures/`). The site says so, and that Element X shows few widgets yet.
- The scenario is the README's Quickstart on the bench's single model (D88): no `client` kind there (Dupont Bakery is
  a `project`), and a `folder` has no room, so Element hangs Dupont Bakery under Acme Studio.
- Found while capturing, said on the site and left to later work: a guest can post in a room's timeline (power levels do
  not follow `message.write`); a text command cannot carry a list (`delegation.grant` cannot be typed in Element: asked
  through the API, confirmed from the device).

## The nightly pass (oz-stroma-11)

- The Stroma bench's nightly pass is `bench/night.sh` in this repository (it was a script of the operations machine):
  every series one by one, so that the result names the series that failed; IMPORT left out on a bench whose Stroma
  account is not a MAS account, as `--series all` does (the nights of 2026-12-08 and 2026-12-09 were red on IMPORT X1
  for that reason alone, every other series green).


## Everything is an action: the catalog (stroma-15)

- **Folders**: every action is `actions/<namespace>/<id>/` (`action.toml` + `input.schema.json`); Stroma's own are in
  `actions/stroma/`, embedded by `stroma-actions/build.rs`. `schemas/actions/*.json` moved there (git history follows);
  their `x-stroma` moved into `action.toml`; the catalog's JSON form (API, SDK, MCP) is unchanged plus new members.
  The manifest's `executor = "builtin"` covers every Rust executor of the crates (authz, invitations, requests…): the
  crate that runs an action still registers it (`Catalog::register_socle`).
- **Commands from the catalog**: the hard-coded table of `dm_commands.rs` is gone; every action has its `command`
  (`!create` canonical; `new`, `nouveau`, French words and the former words kept as `aliases`), and the positional
  syntax comes from `args`/`keywords` of the manifest. A duplicate word is refused when the catalog is loaded (the
  daemon does not start). `!adopt` (it walks a room and its children) and `!secure` stay commands, not actions.
- **Renamed** (reversed by oz-stroma-25, below): `capability.enable`/`capability.disable` are `action.enable`/`action.disable` (`former_ids`). Both names
  are accepted everywhere (API, commands, held calls, models' `actions:`/`approvals:`, delegations, bounded tokens:
  `stroma_actions::RENAMED`); the journal records the new name. Bench series updated (C1, C18, S14, M5).
  The input field stays `capability` (what is enabled is a capability, a service with several actions).
- **Reading**: `space.view`, `space.list`, `space.tree` and `action.list` (`!help`) are actions; a read that goes
  through is not journaled (decision 18), a read refused is (rule 4: every request that does not go through). The
  API's `GET /tree`, `/nodes`, `/search` stay as they were (filtered by `view`, not through the pipeline): unchanged v1.
- `member.remove` was declared in the default model but never implemented: removed (`role.revoke` removes a role).
- `graph.import` (named in the fiche's list) is not an action: `stroma import` is the administrator's command (start-up,
  outside actions, as answered on 2026-12-11).
- **Received actions** (`action.create`/`update`/`revoke`): the package is sent first (`POST /action-packages`,
  multipart or raw zip) and the call names its `upload` (a held call keeps a small input). Only on an organisation (a
  top-level space, `manage`); an agent waits for the owner (`approval = { by = "manage", when = "agent" }`). Executor
  `http` only on a capability this Stroma already serves (`service`; the operator keeps the endpoints and their signing
  secrets); `actions` otherwise. A manifest's `approval` applies through the approval Gate (`with_catalog`), after the
  policy's rules (the model wins). A received action that depends on a revoked one is unavailable (`409 unavailable`).
- **Widgets of received actions**: served by the daemon on `[widgets] origin` only (Host checked), never on the API's
  host; placing them in rooms, the socle's own widgets and the generic form are stroma-16.
- **Composed actions**: a step that waits for an approval stops the sequence (the composed call fails, saying which
  step waits); no rollback of the steps already done; no preview of a composed action.

- (bancs-nuit-fix-2026-12-10) MODEL is left out the same way where no `bench/config/model.tests.yaml` exists (no
  overlay: the Stroma bench's nightly pass), and each series left out is written in the log and in `not_run` of
  bench-night.json; the night of 2026-12-10 was red on MODEL alone, which had nothing to test there (`0/0`, exit 1)
  while Organyzm's nightly pass played it green (19/19). `--series model` without tests now exits 2, "not run".

## stroma-13 (transfer between two Stroma, part A, 2026-12-10)

- **The branch is the unit, the operator drives each side** for an owner (`stroma export --as`): not yet a request from
  the owner's device agreed by the destination's server (brief: "signed request of the owner, agreement of the
  destination"). The package is signed by the source Stroma's key and checked against keys trusted at the destination.
- **Accounts travel by field names only** (redeposit, the brief's default); sealing them for the destination is left for
  later.
- **The roles inherited from above the branch are brought onto its root** (each person's strongest): the rights stay
  the same once the branch has no parent. A person with a direct role at the root keeps the stronger of the two.
- **The freeze is the root's archive flag**, set by the export even for a kind that cannot be archived; restoring is
  refused while the transfer holds (rule `transferred`).
- **History**: the old rooms stay readable behind their tombstones and are the new rooms' predecessors; the journal of
  the branch travels (action, actor, status, time). Messages are not copied into the package (no exported history yet).
- **Purge** erases the branch's capability accounts and installations at the source; rooms and roles stay (the history
  readable). Erasing a room's history is the homeserver's admin API.
- **Bench**: a second server (`bench/stroma2.conf`) federated with the Stroma bench only, for the TRANSFER series: the
  one exception to "no federation tested" (decision of 2026-12-08).

## stroma-13 (remote nodes, part B, 2026-12-10)

- **The operator drives each side for a person** (`stroma remote servers|offer|accept|unlink --as`), as for the
  transfer (D166 (a)): the list of servers is not yet written from the owner's verified device (brief: "demande signée de
  la propriétaire + confirmation"), nor are offers actions of the write path. Each side checks the person's rights on
  what it holds (owner of the root, of the parent, of the node moved).
- **The roles that come down are written on the child node** (`role_grants` rows marked `remote:<link>`), not
  evaluated across servers at each decision: the same decisions, tuples and room invitations as a local role, with a
  delay bounded by `[remote] refresh_secs`; withdrawn past `stale_after_secs` without a valid answer, or at once when the
  parent refuses. A role given locally on the child wins over the one that comes down (even a weaker one).
- **Trust per server** is the transfer key of each Stroma: the parent checks the key the organisation's owner listed
  for that server, the child the key it trusts for the parent's offers (`[transfer] trusted_keys`, `--trust`). The
  Matrix server signing keys are not used.
- **Not carried across**: the parent's visibility (internal/public), the space hierarchy (`m.space.child` across
  servers), several remote parents, moving a remote child back below a local parent, a child's unlink told to the
  parent. Organisation-wide things of the brief (AI, keys, instances, search, "en région") are out of this item.
- **No new crate**: the fiche named `stroma-interop`; the code lives in the daemon (`remote.rs`, next to `transfer.rs`)
  and its CLI, which already hold the transfer keys and the database.
- **Bench**: the REMOTE series runs on the two-server bench of the TRANSFER series (bench/stroma2.conf), with
  `[remote] refresh_secs = 5`, `stale_after_secs = 30`; not part of `--series all` nor of the nightly pass.

## Organyzm's actions (oz-stroma-12, 2026-12-10)

- **Three kind fields and a joint call, generic, for Organyzm's RACI** (Organyzm's a-trancher D, default taken):
  `from_parents` (the roles of `scope: here` of every parent hold on a node of that kind, recursively through such
  nodes; OpenFGA `shared_by`), `link` (the permission asked on such a node to give it a parent or take one away),
  `share_below` (a `share: false` node whose sub-spaces may be shared: a person's My space, root of her private
  spaces), and approvals `on` another target than `node` with `ask: "*"` (a joint call: the people of the target
  accept, the approver answers for that target only). The brief (« tout membre d'un parent modifie l'action », « tout
  le monde peut mettre tout le monde dans un RACI », « Mon espace racine des espaces privés ») could not be written with
  `scope: here` roles and `share: false` as they were.
- The preview's impacts (`access.gained`/`lost`) of a parent added to such a node still count only the roles that
  hold below (not those shared by the parents): the effect is right, its preview says less.
- `ask: "*"` lets a person who does not see a space propose to put a node under it, by its identifier: the space's
  people decide; the proposer learns nothing of it but "held".
- Bench: `bench.password(user)` reads a newcomer's password too (devices.py newcomer), so a developer's series may run
  a newcomer's device (Organyzm's ACTIONS: Léa accepts from hers).
- **The image build touches the workspace's sources first** (deploy/Dockerfile): the cargo target cache of the build
  host is shared by every branch and both benches, and a git archive dates each file at its commit; a branch committed
  before another branch's build found that branch's artifacts fresh and failed to compile (fields `from_parents`,
  `link` "not found": the crates of the other branch). The workspace's crates are compiled again at each build, the
  dependencies stay cached.

## stroma-16-centre (command center, Impulse, generic form, secrets by link)

- **Own widgets for the socle's actions** (Julien's decision 4): not delivered; the socle goes through the generic
  Actions widget, and a received action that declares `widget` gets its own in the command center (D196).
- **Forms in memory**: a restart of the daemon drops the forms in progress (30 minutes at most); the thread asks only
  the required fields that are missing (D193).
- **The command center's widgets** are written when it is created, and once per start of the daemon for an older one:
  a capability enabled or an action received later shows at the next start (D192).
- **Polls** use the unstable MSC3381 types (those today's clients send and show) (D194).
- **device = true of a received action** is still ignored (D197).
- The command rooms imported (D68) no longer run anything: they point to the command center (D190).
- Element X: the thread and the polls are the reference form; checked on the bench with matrix-js-sdk (Element Web's
  code), not with Element X itself (no Element X on the bench).

## stroma-17-installation (stroma init, the setup approved by an owner, the default flows)

- **The model by action applies at the next start** (`model.set`, approved, its effects shown by `model.preview`): the
  brief asks for configuration "loaded by actions, no longer by a restart when possible"; the kind set is (`kinds.set`,
  at once), the model is shared by too many components to swap live (D203).
- **An approval flow added by `flow.create`** serves the rules that name it from the next start; a flow of actions with
  a trigger runs at once (D206).
- **The setup is skipped on an instance already configured** (spaces exist, e.g. Organyzm in production) and is off
  without owners named (D201). Organyzm's production does not run a setup.
- **Flows run as `@stroma` only**, a role limited to `matrix.reconcile` and `person.notify`; a flow acting for a person
  (`plan.run` with a trigger, Julien's 2026-12-11 16:04) is for a later step. What a flow changes never triggers another
  flow (depth 1) (D205).
- **The questionnaire lives in memory** (30 days): after a restart it is sent again unless a setup already waits for its
  approval (D207). The owner's rooms and questionnaire wait for their first device with encryption (a message
  encrypted before it exists could never be read by it).
- **Stroma's own verification request does not reach the emojis yet**: Element Web shows it ("Verification requested",
  screenshot on the site), accepts it and starts the SAS; Stroma's crypto starts it too, but its device does not answer
  and Element gives up after a minute. The verification the person starts (the member Stroma → Verify, as since
  stroma-05) works and is what the bench's setup uses; the welcome message says both. Stroma asks once, since a request
  still pending cancels the one the person starts (the Matrix rule) (D210). To be taken up (a later step).
- **Element X**: the setup (thread, polls, verification request) was checked in Element Web on the bench, not in
  Element X (no Element X on the bench); the polls are the unstable MSC3381 ones both clients show.
- **The Conduit family**: `stroma init` detects it and prints the admin-room message; not tested (no Conduit on the bench).
- `stroma init "Name"` (the API command of before: create an organisation) still works when no installation option is
  given; the documentation no longer shows it (D208).
- **Rescue of an organisation without owners**: an administrator's command outside actions, `stroma owner`, journaled
  as `role.grant` by Stroma (D209).
- The setup's messages are plain sentences; the other messages of Stroma stay as they were (stroma-18 makes them
  readable), and the socle's actions still go through the generic Actions widget (stroma-18, D196).

## stroma-18 (the story, the socle's screens, Stroma in plain words)

- **The socle's screens are modules of one app**, not one widget each: `actions/stroma/<id>/widget/screen.js`, built
  with the Actions widget's kit and served on the API's origin (the socle ships with Stroma); a received action's
  widget stays a static page from the widgets' origin (D211). The internal actions have no screen (nobody launches
  them by hand). Julien's decision 4 is met for every main and expert action (42).
- **A new read, `space.people`** (`!people`), to pick a person in a widget: who is in a space, for whoever sees it
  (D212). Roles are offered as owner, member, guest (the default model's); another role of a model is typed in the
  command center.
- **Names**: a person by their display name on their own homeserver (kept ten minutes), else their Matrix ID; the
  device a request came from is no longer said in the answer (`trust` in the metadata) (D213). Capabilities' actions
  say `mail send` until their manifest gives a `label` (the bench's e-mail example does) (D214).
- **The README speaks to the people who run an organisation**; the developer material moved to
  `docs/developers.md`; this file is no longer in the documentation's index (D215).
- **The site tells Acme Studio's year** in ten chapters with screenshots of Element Web on the bench. On the bench the
  first spaces of Acme are made by a script as Lea through the API (the same actions as the command and the widget),
  and Ms Dupont has an account on the bench's server, not on her own (federation is not tested). Element X is not
  captured.
- **Stroma's own verification request still does not reach the emojis** (D210, D216): not taken up here. The setup's
  check U3 (`site/captures/setup.mjs`) reports it as a known gap (GAP, not a failure) and the run goes on with the
  verification Lea starts herself; it will show OK once the gap is closed.
- **A room being created when the daemon stops**: its creation and attachment now run in a task of their own that the
  daemon lets finish (five seconds at most) before it exits; the GRAPH series' G11b had seen one space get two rooms
  after a cut, one night in five. A daemon killed outright in that window still leaves an orphan room (reported by
  reconciliation).

## stroma-19 (barriers: a kind that stops what is held above it)

- **The option is `inherit: false`** of a kind (the brief's recommended name; a-trancher D223). Generic: no kind of
  Stroma's sets uses it; Organyzm will for its `personal` and `private` (oz-stroma-22).
- **A barrier counts as a root for rights**: it keeps an owner (its creator; who turns a node into one, when nobody
  owns it), its people are its insiders, not the organisation's (a role held only behind a barrier makes nobody a
  member of the root: D224), `internal` stops at it.
- **Leaving an organisation is a new action, `member.remove {node, user}`** (`manage`, D227): every role of the person on the
  node and below it, barriers included (decision of 2026-12-01: who is removed from the organisation loses her own
  space too). `role.revoke` keeps its meaning (one role on one node). A barrier left without owner by it stays,
  nobody's and seen by nobody; the brief's "transmission approved by an owner of the root, without reading" is **not**
  built: the administrator's `stroma owner` gives it an owner (D225). Its writes are one per role (not one
  transaction): a failure midway leaves the roles already removed removed; calling it again finishes.
- **`one_per_person: true`** (D226): "a person" is whoever holds **owner given on** a node of that kind; checked by the
  Authorizer on `space.create`, `space.adopt` (the caller), `space.move`, `space.add_parent` (the node's owners), not
  in the graph store (it does not know roles): two creations at the same instant could both pass, and an owner role
  given later on a second one is not checked.
- **Archiving an organisation archives what is below it, barriers included** (an archive of a space covers its
  descendants, as before); a barrier itself cannot be archived, renamed or moved by someone above it.
- **The barrier kinds the store checks (last owner) come from the kind set at start-up** (`Authz::with_kinds` or the
  model's kinds); stores opened outside the daemon (`stroma owner`, transfers, remote links) do not check it. A kind
  set changed while running (`kinds.set`) is seen by the Authorizer at once, by the store at the next start.
- **Changing `inherit` of an existing kind** (a new kind set or model): the tuples of the nodes of that kind are
  recomputed when one of them changes kind or moves, else by `stroma authz compare --fix` (also the nightly
  comparison with `compare_fix`). Postgres decides at once.
- The preview of a move (`access.*`) ignores the ancestors a barrier gains; for a node moved under a barrier it may
  still count roles above the barrier: the effect is right, the preview says more.

## oz-stroma-23 (the caller's own account first, copying an installation)

- **One genre more, `user_or_space`** (Organyzm's a-trancher D243), rather than a list of genres in the manifest: the
  caller's own account when she has one and the call names no instance, else the space's. Her account carries her own
  **settings** (not secret, a new nullable column of `capability_secrets`), sent in place of the installation's: an AI
  of one's own has its provider and model. A person has one account per capability (instance `default`), as before.
- The capability must still be **enabled where the call runs** (the Gate is unchanged): a person's own AI serves her
  wherever the AI capability holds, not in a space where it was turned off.
- **`account.disconnect`** (new, no node, like `account.connect`): one's own account forgotten; not for a space's
  account (turn the capability off, or set another account).
- **`action.copy`** (Organyzm's a-trancher D242): one installation copied (the instance that serves on `node`) with
  its settings and its space account, never the spaces below nor a person's own accounts; the account is re-sealed
  for the other space's row. A copy onto a space where the same instance already lives replaces it. Not offered by a
  kind nor a flow; an agent waits like for `action.enable` when the model says so.

## oz-stroma-22 (stroma place)

- **`stroma place` is an operator command, not an action**: it moves a node of a kind `move: false` (Organyzm's own
  spaces, roots before, now under their organisation) without asking the Authorizer; `one_per_person` and the model's
  permissions are the list's to respect (Organyzm's migration tool builds it). Each entry is its own transaction: a
  failure midway leaves the entries already placed placed; played again, they write nothing.

## oz-stroma-22 B (a space never shared lets in its own agent)

- **The own agent is named by the configuration, not by the model** (`[agents] node_agent`, a full Matrix ID with
  `{key}`): the agent's server is the operator's to say (no server name in a model), and the account need not exist
  nor be registered as an agent when it is given its role (Organyzm's Glia service makes the account at its
  invitation). Only `role.grant` on the node itself is let through: `member.invite`/`member.join` and visibility stay
  refused, and only the agent of the node granted on (a node below has its own). The match ignores ASCII case
  (Organyzm writes the key in lower case). Default taken: a-trancher D249.

## stroma-20 (channels: Discord, Signal, a fake one)

- **The connector is a worker of the daemon**, not a process of its own (the brief: "a connector process"): it needs the
  write path, the application service's namespace (guests), the vault and the inbox's events, all in the daemon; an
  adapter's own transport (signal-cli) stays a separate process. Splitting it out later changes no table nor action
  (a-trancher D257).
- **Discord without serenity**: a small client of its own (REST with reqwest, the gateway with tokio-tungstenite on the
  rustls/ring of the rest of Stroma): serenity would bring a second HTTP and TLS stack; the translation is unit-tested,
  the real service only by the DISCORD-REAL series once a test bot is given (not run: no token) (D258).
- **"channel" is an account of the configuration** (`[[channels.accounts]] id`) in every action; an **identity holds for
  a service** (`platform`): linked through one Discord bot, linked for every bot of Discord on this Stroma (D259).
- **Guests** are accounts of Stroma's namespace (`@<user_prefix>ch_<platform>_<id>`), their role given by the person who
  connected the place (`role.grant` as her, after `channel.admit`); a guest's call of the agent is neutralized in the text
  (a word joiner after the `@`), so an agent that reads text (Organyzm's Glia) is not called (D260).
- **A linked person who is not a member** asks for access (`access.request`, permission `view`) and writes as a guest
  meanwhile (D261). **`identity.unbind`** is the person's own only (an owner's way is not built, D262).
- **`channel.create_place` links at once** (one call, one journal entry: made and linked), rather than a second call of
  `channel.link` (D263).
- **Attachments travel as links** (the outside file's address in the text; a Matrix file is announced by its name), not
  through the media repository yet (D264).
- **An archived node ends its links**; a place the connector made is kept read-only in an "Archives" category of its
  host, another one is left (D265). No history import; leaving a place takes no role away (defaults of the brief).
- **Signal**: refusing an entry uses `updateGroup removeMember`; signal-cli's exact JSON-RPC names are unit-tested against
  a fake signal-cli, not the real one (no number: oz-stroma-25 part B) (D266).
- **The bench**: two fake accounts in the daemon (`fake`, `fakehost`), their routes behind a token; the bench's model gets a
  kind `vault` (encrypted, never hydrated) for K3; Eve plays the agent (`[channels] agent`); MAS's static client gets the
  redirect URI of channels.
- **DISCORD-REAL** (complement, 2026-12-15, test bot « Organyzm (test) » in the server Reskif Studio, shared with other
  uses): the account gets `category` (a shared server: made, moved, archived and heard only in one category; archives
  stay there instead of "Archives"), `slash_commands` (`guilds`: no global command) and, for tests only,
  `test_person_prefix`; an account's `hosts` attach a server the operator installed the bot in **without an
  installation's proof** (`channel.attach_host` without `proof`, still the right to manage): the bench's way while no
  client secret is given, and a real one for an operator who installs by hand. Found by the real server: archiving
  replaced the everyone role's overwrite (a private channel became visible to all) and left the members' own overwrites
  able to send: now every overwrite loses "send" and keeps its view; the connector's webhook is the one named "Stroma"
  (another webhook of the same application, e.g. a test's, is not its own). Not proven for real: a linked person (no
  second Discord account, no client secret: R6 calls the agent's rendering, not a linked person's call) and the OAuth
  installation.
- **Channels for an application's own screens** (complement, 2026-12-15, Organyzm's connectors): `[channels] done_page`
  (the end of a sign-in, MAS's or the service's way back, redirected to the application with `outcome`, `channel`,
  `call` and `reason` instead of Stroma's raw page; the outcome is read from what the raw page would have said),
  `GET /channels/link/{token}` (what a linking page shows, without a session, nothing used), `GET /channels/hosts?node=`
  (the hosts attached to a space or above), `GET /channels/links/{id}/invite` (a place's invitation again: an adapter's
  `invite`, Signal's group link, a week's Discord invitation; for who sees the space) and each account's `contact` in
  `GET /channels` (the adapter's: Signal's number and its signal.me link; or the account's `contact` of the
  configuration). No migration: an invitation is asked to the service again rather than kept.
- **The private conversation answered** (found by Organyzm's bench, 2026-12-15): the agent's answers in a person's own
  space went nowhere outside (only links carried messages out); they now go back to her private conversation with the
  channel she last wrote from there, once unchanged for 5 s (followed 5 min at most), prefixed with the agent's name.
  A fake account may play a service (`platform`); the room's notices of a connection speak `[channels] language`.

## oz-stroma-25 (one term: capability)

- **`capability.enable`, `capability.disable`, `capability.copy` are the names again** (Julien, 2026-12-15: "Capability
  c'est le bon terme !"): what is enabled, disabled or copied is a capability, so the action says so. `action.enable`,
  `action.disable` and `action.copy` are their former names (`former_ids`, `stroma_actions::RENAMED` the other way
  round): still accepted everywhere the earlier rename was (API, commands, held calls, models' `actions:`/`approvals:`,
  delegations, bounded tokens), the journal records the new name. Nothing is migrated: calls journaled under
  `action.*` or `capability.*` stay as written (the bench series count both names). "action" keeps its meaning: an
  entry of the catalog, which a capability serves several of.

## OAuth capability without its provider (Organyzm's production, 2026-12-16)

- **A manifest with `[oauth]` loads without `[capabilities.services.oauth]`**: Organyzm lays Notion and GitHub in
  production before an OAuth application exists at either provider (none given yet). Before, the daemon refused the
  configuration; now it warns at start, serves the capability's actions, and `POST /accounts/{capability}/connect`
  answers `503 oauth_not_configured` (distinct from `no_oauth`, a capability whose accounts are API keys).

## oz-stroma-28 (an agent present by its own role, Organyzm's Glia switch)

- `[agents] present_acts` lets an agent act for a person without her delegation where a role of its own holds: the
  rule "delegation ≤ rights" still holds (her rights and the agent's are both checked at each call), "an agent never
  approves" and "every call journaled" too; what changes is that the person does not sign a delegation first. Asked by
  Organyzm (Julien 2026-12-17: Glia a switch in the Capabilities, on by default, option B), off by default here.
- Stroma does not check that the person named in `on_behalf_of` asked the agent anything (e.g. the message that
  called it): it checks her rights and the agent's. A misbehaving agent present in a space could act there for any
  person present, within both rights, for the configured actions only; with a delegation it could already act for
  everyone who delegated to it. Checking the calling message (its event, its sender, its mention of the agent) is left
  for later (a-trancher of Organyzm).
- Without a delegation, a call outside `present_acts` is held for the person named rather than denied (when presence is
  configured): she sees it in her command center and refuses it if she did not ask.
