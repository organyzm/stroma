# bench

The Stroma test bench: one homeserver with Stroma, installed as a third party would, on a server
behind its existing Traefik. People test by hand in Element; the **BENCH** series checks it
automatically.

| Part | Where |
|---|---|
| Synapse 1.164.2 + Postgres | `https://matrix.<domain>` (client API only; federation off) |
| MAS (sign-in, password) | `https://auth.<domain>` |
| Element Web | `https://element.<domain>` |
| A developer's web client (overlay `site/`, nginx) | `https://app.<domain>` |
| stroma-daemon (image from `deploy/Dockerfile`, built on the server) | `https://stroma.<domain>/_stroma/` (API, Tree widget); bench network; loopback port for checks |
| OpenFGA, Mailpit | bench network; loopback ports for checks |
| Capabilities `capability-send-email` (examples/capabilities/send-email) and `capability-echo` (bench/capabilities/echo) | bench network (python:3.13-alpine); loopback ports for checks; the e-mail widget only at `https://mail.<domain>/widget/` |
| Capability `capability-tickets` (examples/capabilities/tickets, written with @matrix-stroma/sdk) | bench network only (node:24-bookworm-slim, TypeScript sources run as they are, the SDK linked by install.sh) |

Names, ports, the SSH target and the lock are in `bench.conf`; the domain is `stroma.build.organyzm.me`.

## Two benches side by side

| Bench | Conf | Domain | Home on the server | Lock (operations machine) |
|---|---|---|---|---|
| Stroma | `bench/bench.conf` (default) | `stroma.build.organyzm.me` | `/opt/stroma-bench` | `/tmp/stroma-bench.lock` |
| Organyzm on Stroma | `bench/oz-stroma.conf` | `oz-stroma.build.organyzm.me` | `/opt/oz-stroma-bench` | `/tmp/oz-stroma-bench.lock` |
| Stroma, second server (TRANSFER series) | `bench/stroma2.conf` | `stroma2.build.organyzm.me` | `/opt/stroma-bench2` | `/tmp/stroma-bench.lock` (the Stroma bench's) |

Same tooling, another conf: `bench/run.sh --conf bench/oz-stroma.conf …` (or `STROMA_BENCH_CONF=bench/oz-stroma.conf`,
also read by `bench/journal.sh`). `--deploy` puts the chosen conf into the deployed copy as `bench/bench.conf`, so the
server's scripts and series need nothing else; a series refuses to run on a copy deployed for another bench. Each bench
holds only its own lock: one run at a time per bench, the two benches at the same time. Their daemons' images are
built one at a time on the server (`flock /tmp/stroma-image-build.lock` in `install.sh`). On the shared `traefik`
network every service another bench also has gets a name of its own (see below). The old Organyzm build bench keeps
`/tmp/organyzm-bench.lock`.
Secrets are generated on the server into `<home>/secrets` (root only), never in the repository.

## Commands (operations machine)

Every command holds its bench's lock (one run at a time on that bench; another bench runs meanwhile).

- `bench/run.sh --deploy`: copy the committed tree (`git archive HEAD`) to the server, build the
  daemon's image there, write the registration with `stroma register`, start the stack, create the
  accounts, then run the BENCH series.
- `bench/run.sh`: the BENCH series only; `bench/run.sh --series graph` the GRAPH series, `--series authz` the
  AUTHZ and ROOMS series, `--series requests` the REQUESTS series, `--series approval` the APPROVAL series,
  `--series capabilities` the CAPABILITIES series, `--series widgets` the WIDGETS series (needs `node` and `chromium` on the
  operations machine), `--series sdk` the SDK series, `--series mcp` the MCP series, `--series socle` the SOCLE series, `--series model` the MODEL series (a developer's model tests, below), `--series import` the IMPORT series (only
  on a bench whose Stroma account is a MAS account, `oz-stroma.conf`), `--series all` all of them (IMPORT included where it
  applies).
- `bench/reset.sh`: erase the bench's data (rooms, events, Stroma's inbox) and install it again;
  the accounts and passwords stay the same.
- `bench/journal.sh [lines]`: the daemon's structured journal (one line per transaction and per
  event).

## The nightly pass (`bench/night.sh`)

Every evening at 22:00 Europe/Paris (systemd user timer `stroma-bench-night` on the operations machine), the Stroma bench
deploys main, resets, then runs every series one by one, holding the bench's lock for the whole pass (it waits up to
4 h for a run to end). It runs only when main changed since the last green pass (otherwise one line "unchanged ... nothing
run" in `bench-night-skips.log`); `STROMA_NIGHT_FORCE=1` runs it anyway. The result goes to
`~/.local/state/stroma/bench-night.json` (`date`, `sha`, `ok`, `failed`, `not_run`, `series`, `minutes`, `log`,
`green_sha`), which the alert of a red night reads. A series runs only where it applies, as `--series all` knows, and one
left out says why (a line `== series <name>: not run (<why>)` in the log, `"not_run": {"<NAME>": "<why>"}` in the JSON):
IMPORT only on a bench whose Stroma account is a MAS account (`oz-stroma.conf`: on this bench its first check cannot
pass), MODEL only where `config/model.tests.yaml` exists (a developer's overlay lays it; the nightly pass deploys none:
Organyzm's nightly pass plays it with Organyzm's model). `--series model` without tests says "not run" and exits 2 (nothing
tested is not a pass). `STROMA_NIGHT_SERIES="<name> ..."` makes a partial pass (it never sets `green_sha`). The operations machine fetches main first and runs main's own `bench/night.sh`
(`STROMA_NIGHT_REF=origin/main`), in its own worktree, never in the main checkout. Organyzm's nightly pass on the
second bench follows it (Organyzm's `tools/bench/night.sh`, only when Organyzm's main changed).

## Accounts

Alice (owner), Bob (member), Carla (guest), Dan (no role), Eve (agent): `@alice:<domain>` …
They have no role until a series (or a person testing by hand) gives them one: roles live in Stroma
(`!grant <node> <@user> <role>`), not in the accounts. Their passwords and the
Element address are in `<home>/secrets/test-accounts.txt` on the server (root only).

## BENCH series (`series/bench.py`)

- **H** health: Synapse, MAS, sign-in delegated to MAS, Element, OpenFGA, Mailpit, daemon live and ready.
- **R** registration: Synapse loaded the file written by `stroma register`; the homeserver reaches
  the daemon (appservice ping); `@stroma` cannot act as a person; the namespace is `@stroma` and
  `@stroma_*` only, exclusive, with no rooms or aliases.
- **A** the five accounts sign in.
- **T** Alice creates a room and invites `@stroma`: the invite is recorded in Postgres and logged.
- **I** idempotence: a transaction sent twice is written once; an event already seen is not written
  again; a wrong token is refused; the daemon stopped while rooms are created, then started: the
  homeserver's retried transactions are recorded, each event once and logged once.

Stroma only receives the events of rooms it is invited to or a member of (no room namespace): a
room created without inviting `@stroma` is not its business.

## GRAPH series (`series/graph.py`, stroma-03)

Alice and Bob sign in to the API with OpenID tokens; Alice builds Acme > Clients (folder) > Dupont (project) >
Maquettes (deliverable) > Corriger le header (task) and a branch of 1,003 nodes; then:
**G1** only nodes that need a room have one; **G2** rooms hang under the nearest space; **G3** "Open" a task;
**G4** the branch moved in one call, room IDs unchanged, links and join rules right; **G5** cycles refused, also
two crossed moves at once; **G6** Alice cannot write structure in a room @stroma created; **G7** an adopted space:
@stroma joins by itself, `!adopt`, a hand-made difference corrected, a stray child reported; **G8** archive makes
rooms read-only, restore writable; **G9** Bob (level 0) refused in his command room and through the API, both
journaled; **G10** `!tree` with matrix.to links, the Tree widget served through Traefik; **G11** the daemon cut while
commands are sent: each runs once, the projection resumes at its cursor, one room each on the homeserver.

At the end the run's roots are archived and Alice leaves the run's rooms (her command room stays): Element stays
tidy for people testing by hand.

## AUTHZ and ROOMS series (`series/authz.py`, stroma-04)

Alice builds Acme > Web (team) > Clients (folder) > Dupont (project) > Maquettes (deliverable), and Ops (team); then:
**Z1** Bob, member of Web, contributes in Maquettes three levels below (reason: `member on Web (3 levels above)`);
**Z2** Carla, guest, sees it but is refused, with the reason; **Z3** the only owner of a root cannot be removed;
**Z4** a member may not give roles; **Z5** the tree is filtered by `view` (Dan sees nothing, Bob sees Web and below);
**Z6** refusals journaled; **Z7** `stroma authz compare` in the daemon's container: 0 differences with OpenFGA;
**Z8** the grouped check (`POST /can`, D121): Bob's answers in one request, in order, the same as `GET /can` one by one,
Acme (hidden from him) `not_found`; a check for someone else and 101 checks refused (400); five grouped requests at
once all answered.
**M1** Bob invited to the rooms of Web and Dupont, not Acme's; **M2** owners moderate (50); **M3** Dupont moved
under Ops: same room ID, Bob removed from it; **M4** role removed, removed from Web's room; **M5** Dan never invited
by @stroma; **M6** Alice invites Dan by hand, @stroma withdraws it (no role). Result in
`<home>/state/authz-last.json`; the last line is `RESUME AUTHZ+ROOMS: n/m ok`.

The daemon compares the OpenFGA tuples with Postgres every night (`[authz] compare_hour_utc`, default 02:00 UTC);
`bench/systemd/stroma-bench-authz-compare.{service,timer}` is a proposed host timer doing the same from outside
(not installed).

## REQUESTS series (`series/requests.py` and `series/requests-client.mjs`, stroma-05)

The encrypted part runs in a `node:24-bookworm-slim` container (host network) with matrix-js-sdk 45.2.0 and its Rust
crypto, the code Element Web runs; it is installed once into `<home>/state/requests-client` (root only), where the
recovery keys of the test accounts' identities are kept between runs (never in the repository). Bob owns the run's
tree (Req > Website); Carla and Dan have no role there. **Q1** `!secure` gives the encrypted command room, created by
`@stroma_device` (MSC4190), rotation after every message; **Q2** Bob's device cross-signed; **Q3-Q4** Bob verifies
Stroma by emojis, confirmed on `/_stroma/verify` (HTTPS), Stroma then holds his identity as verified; **Q5** a request
from his verified device runs (by space name); **Q6** the same request ID twice runs once; **Q7** a device he did not
sign is refused; **Q8** a key Stroma only got by import is refused; **Q9-Q10** Dan confirming through Matrix only stays
unverified and refused, "They don't match" cancels; **Q11** Bob vouches for Carla (a wrong key refused); **Q12** Carla,
verified, without a role: refused by the model with the reason; **Q13** Carla's identity reset: refused; **Q14** `!vouch`
in the unencrypted direct message denied (device-only); **Q15** journal lines in the spaces' rooms without the input;
**Q16** the device proof and the request log in Postgres; **Q17** the page asks for its code. Carla's identity is
reset every run, allowed as MAS allows it (`POST /_synapse/mas/allow_cross_signing_reset` with the MAS shared secret).
Result in `<home>/state/requests-last.json`; the last line is `RESUME REQUESTS: n/m ok`.

For people testing by hand: the verification page and its code are in `<home>/secrets/test-accounts.txt`.

## APPROVAL series (`series/approval.py`, stroma-06)

The bench runs the model `bench/config/model.yaml` (`stroma/default` plus: a member may ask `space.archive`,
`space.rename` and `space.set_kind`, which wait for someone who holds `manage`): `space.archive` with the default
flow (ask the owners, remind after 48 h, expire after 7 days), `space.rename` with the same flow and delays of
seconds (`remind_after: 20s`, `expire_after: 75s`), `space.set_kind` with the test flow `bench/decides`
(`config/flow-decides.yaml`), which tries to approve. Eve is an agent (`[agents] users`). The encrypted part is the
client of the REQUESTS series in mode `approval`. Alice owns the run's tree (Approval > Clients > Dupont, Atelier,
Kinds, Direct, Preview), Bob is a member; Alice vouches for Eve so that rule R3 lets Eve through and the core itself
judges her. **P1** set-up (Alice and Bob verified, Eve vouched for); **P2** Bob asks to archive Dupont: held, waiting
for Alice; **P3** Alice asked in her command room; **P4** Eve (agent) says yes: refused by the core; **P5** a yes from
a device of Alice she did not verify: refused (`device_unsigned`); **P6** Alice replies `oui`: approved, archived;
**P7** Bob told; **P8** the rename: Alice reminded; **P9** the rename expires, Bob told, a late yes refused; **P10** the
test flow's decision refused, the wait cancelled; **P11** Alice archives without waiting; **P12-P14** `held_calls`,
`held_log` and `action_calls` in Postgres; **P15** the dry run says held and who is asked; **P16** the decision's
line in Dupont's room. Eve stays vouched for between runs: she is the bench's agent for people testing by hand (since stroma-06 the
REQUESTS series uses Dan, never verified, for Q9).
Result in `<home>/state/approval-last.json`; the last line is `RESUME APPROVAL: n/m ok`.

For people testing by hand in Element: archiving by a member waits 7 days unless an owner replies; renaming waits
75 seconds (bench delays).

## SOCLE series (`series/socle.py`, oz-stroma-02)

The generic rules an organisation like Organyzm needs, with the bench model (`bench/config/model.yaml`, which adds to
what the other series see only: a role `crew` of `scope: here` that may propose roles, `role.grant: {by: grant, ask:
propose}`, entries `joins: {guest: open, crew: request}`, and the kinds `circle`, `members: here` and `create: manage`,
and `lobby`, unique, never archived nor moved). Alice owns Acme > Web (team) > Clients > Dupont, Ops (team), Circle
(circle), Lobby (lobby). **S1** Bob, crew of Web, creates in Web, refused in Dupont below ("holds there only"); **S2** in
Circle's room only the roles given on Circle are invited (Bob), not Carla (member of Acme) nor Alice (owner); **S3** Alice is
at level 50 there all the same (D69); **S4** Carla enters Circle with `space.join`, Dan (no role) is refused; **S5** Carla
may not create a circle (`create: manage`); **S6** a second lobby, archiving or moving it: refused (`unique_kind`,
`kind_fixed`); **S7** Alice makes Web internal from her verified device (the client of the REQUESTS series in mode
`socle`); **S8** Bob proposes Dan as crew of Circle: held (202), as owner: refused; **S9** Dan takes guest on Web at once,
asks crew there (held), refused on a private space; **S10** Alice approves both from her device: they run with her
authority (`authority` in the held call's output); **S11** Dan is then invited to Circle's room; **S12** `stroma authz
compare`: 0 differences; **S13** refusals journaled. Result in `<home>/state/socle-last.json`; the last line is
`RESUME SOCLE: n/m ok`.

oz-stroma-02b adds to the bench model: `circle` gets the capability echo at creation (`capabilities: [echo]`) and lets its
moderators redact (`redact: 50`); a root kind `personal` is never shared (`share: false`); echo gains `echo.move` (a second
space `to`, manage asked there) and `echo.peek` (private output); `[invitations]` sends links with `mail.send` to Mailpit.
**S14** Circle got echo when created, a project when it became a circle (`by_kind`), a team none; **S15** in Alice's
personal space: a role for Bob, opening it, an invitation refused (`share: false`); **S16** redact 50 in Circle's room,
100 in Web's; **S17** Alice describes Circle (stored, room topic), Bob refused; **S18** Alice's `echo.move` Circle → Web
reaches echo with both spaces, Bob's refused on `to`; **S19** `echo.peek` answers Alice, the journal keeps `{private:
true}`; **S20** Alice invites Dan's address as crew of Circle B (mail.send, Mailpit), Bob refused; **S21** Dan with
another address's link refused, with his own: crew and invited, the link again refused; **S22** a withdrawn link
refused, no token in the journal.

For people testing by hand in Element: `!grant <Web> @bob:… crew`, then Bob writes in Web but not below it; Bob's
`!role.grant node=<Circle> user=@dan:… role=crew` waits for an owner (`oui` from her verified device).

## CAPABILITIES series (`series/capabilities.py`, stroma-07)

Two capabilities run next to the daemon, plain Python mounted from the copied repository: **mail**
(`examples/capabilities/send-email`: SMTP through Mailpit, `approval = { by = "manage" }` in its manifest) and **echo**
(`bench/capabilities/echo`: per-user accounts connected by OAuth with a fake provider served by the same service, a call back to
the graph with the bounded token, webhooks of `node.archived` and `node.renamed`). Their signing secrets, the key sealing
accounts and the fake OAuth client secret are generated into `<home>/secrets` (root only). Alice owns the run's tree
(Caps > Clients > Dupont > Lab), Bob is a member, Carla a guest. **C1** manifests in the catalog; **C2** not enabled: denied;
**C3** Alice enables mail on Clients with the mailbox (write-only); **C4** inherited on Dupont, field names only, Bob's dry run says
held and which account; **C5-C7** (encrypted client) Bob asks mail.send from his verified device, held; Alice replies oui: done, Bob
told; **C8** exactly one e-mail in Mailpit, with the call ID; **C9** replays (a second yes, the same signed call sent again): still one;
**C10** a changed body, an old timestamp, no signature: 401; **C11** Alice sends at once, a second instance with its own sender;
**C12** disabled below; **C13** a secret in a message refused; **C14** Bob connects echo by OAuth; **C15** his own account in his call,
Carla without one fails; **C16** echo creates a space through the API as Bob, `space.archive` out of its token's scope; **C17** the
archive reaches echo as a signed webhook; **C18** the secret nowhere (journal, held calls, logs, Synapse), sealed in Postgres; **C19** the device proof of a call
(D123): Bob, owner of a folder, sends `echo.hide` from his verified device: the capability's `space.set_visibility`
(device-only on the bench) runs at once, journaled `actor_proof.via = carried` with the call; through the API it waits
for his device (202); from his device on Dupont, where he may not manage, refused (no elevation).
Result in `<home>/state/capabilities-last.json`; the last line is `RESUME CAPABILITIES: n/m ok`.

For people testing by hand: Alice enables mail on a space through the API (`capability.enable` with `account.smtp_url =
smtp://stroma-bench-mailpit:1025`, the bench's Mailpit by its own name); Bob writes `!mail.send node=<space> to=client@example.com subject="Hello"`; Alice approves in her encrypted
command room; the e-mail shows in Mailpit (ssh tunnel to its loopback port).

## WIDGETS series (`series/widgets.py`, `series/widgets-browser.mjs`, stroma-08)

Three parts chained by `run.sh`: `widgets.py prepare` on the server, the browser part on the operations machine (its
headless Chromium over the DevTools protocol, no dependency), `widgets.py finish` on the server. The browser loads each
widget, at the URL `@stroma` put in the room, inside a minimal client page that embeds it as Element does (fills
`$matrix_*`, adds `parentUrl`, agrees capabilities, answers `get_openid` with the person's OpenID token, made on the
server and passed in a private temporary file). Alice owns the run's tree (Widgets > Clients > Dupont) and enables mail on
Clients; Bob is a member, Carla a guest, Dan has no role. **W1** the E-mail widget in Dupont's room, by `@stroma`, pinned
next to the Tree; **W2** none in the root's room (above Clients); **W3** Dan cannot read it (403), the API hides the space;
**W4** the widget on its own origin with its CSP, the capability's actions not published, CORS for that origin only;
**W5** a token of another account (`openid_mismatch`) or said to come from another server refused; **W6** the widget in
Bob's command room, without a space. Browser: **B1-B2** Bob's form active, his send held for an owner; **B3-B4** Carla
read-only, "Request access" asks Alice; **B5** Dan: nothing; **B6** Carla's token in Bob's widget refused; **B7** Alice
sets the mailbox in the widget (write-only); **B8** the Tree widget on the SDK; **B9** the command room's widget lists the
spaces. **W7** Bob's send in `held_calls`; **W8** Carla's `access.request` journaled, no role given; **W9** the mailbox
journaled `[secret]`; **W10** `space.set_visibility` (device-only in the bench model) asked through the API waits for
Alice's own device; she approves in her encrypted room (the encrypted client, mode `widgets`): done; **W11** mail
disabled: the widget leaves Dupont's room and the layout. Result in `<home>/state/widgets-last.json`; the last line is
`RESUME WIDGETS: n/m ok`. `STROMA_WIDGETS_SHOTS=<dir>` keeps the screenshots (desktop and 360 px).

For people testing by hand in Element (Element Web at `https://element.<domain>`): open Dupont's room of a space where
Alice enabled mail, as Bob (the form) then as Carla (read-only, "Request access"); Dan does not have the room.

## SDK series (`series/sdk.py`, `series/sdk-client.mts`, stroma-09)

A third-party script written with `@matrix-stroma/sdk` only (`sdk-client.mts`, Node in a `node:24-bookworm-slim` container, host
network, the SDK's TypeScript sources linked) replays the README's Acme quickstart: Alice is Lea (owner), Bob is Tom
(member of Website redesign), Carla is Ms Dupont (guest of Homepage). The `tickets` capability (examples/capabilities/tickets)
is written with `capability()` and `serve()`, its manifest written by the SDK. **S1** sign-in by password through MAS
then OpenID, API version 1 (also through Traefik); **S2** the organisation with `spaces.create`, stable IDs; **S3** roles;
**S4** README §5 (who can do what, with the reason); **S5** search and the tree in pages, as each sees it; **S6** mail
enabled with its write-only account; **S7** Tom's `mail.send` held: in Lea's `approvals.list()`, followed by Tom, hidden
from Carla; **S8** deciding needs a device (`needs_device`); **S9** Lea sends at once; **S10** a guest's refusal keeps its
stable code; **S11** README §8 (move previewed then done, `set_kind`); **S12** `tickets.open` creates a task through the
API as Tom (bounded token); **S13** Tom's journal; **S14** the guest refused, the SDK's manifest in the catalog, a typed
operation; **S15** the archive reaches the capability as a signed webhook. Then **S16** Mailpit (Lea's e-mail once,
Tom's held one not sent); **S17** the capability refuses a changed body, an old timestamp, a missing or wrong signature,
and answers a replayed call ID with the first result (inside its container); **S18** `stroma` (CLI): `init`, `nodes
create`, `search`, `can` (no), `call key=value`, `calls`; **S19** `stroma install` on the SDK's manifest and `stroma
rebuild` (ancestors table and OpenFGA tuples, 0 differences). Result in `<home>/state/sdk-last.json`; the last line is
`RESUME SDK: n/m ok`.

For people testing by hand: the same script is 20 lines of `@matrix-stroma/sdk` (sdk/README.md); `stroma` is in the daemon's
image (`docker run --rm --network host --entrypoint stroma stroma-daemon:stroma-bench --api http://127.0.0.1:<daemon port>
--homeserver https://matrix.<domain> …` with `STROMA_MATRIX_TOKEN`).

## IMPORT series (`series/import.py`, oz-stroma-01, Organyzm-on-Stroma bench only)

On the Organyzm-on-Stroma bench Stroma runs as **a MAS account**, as Organyzm's core account `@organyzm` does in
production (`STROMA_SENDER=organyzm`, `STROMA_SENDER_MAS=1` in `oz-stroma.conf`): `install.sh` creates the account in
MAS first (a bootstrap registration leaves its name free), then writes the registration claiming it (exclusive
`@organyzm`, `@organyzm_*`; device `@organyzm_device`); its password is `PASSWORD_CORE` in the secrets. The series
signs in as that account and makes rooms with its own token at the template of Organyzm 520690b (nobody at 50, the
discussion restricted to its space), plus Alice's account room and a team space Alice makes herself; then
`stroma import` (in the daemon's container) of 50 nodes: **X1** the account is a MAS account and the registration
claims it; **X2** the dry run lists 50 new nodes, the rooms' origins, writes nothing; **X3** `--apply`: one
transaction for the root and one for the people, journaled `graph.import` by the operator; **X4** replayed: nothing
written, journaled or published; **X5** the rooms made by Stroma's account import `created`: levels rewritten (users
from the roles, Alice 100 → 50), the discussion's join rule restricted → invite, the node state; **X6** Alice's space
imports `adopted`, her level untouched; **X7** a former identifier (with i and u) resolves: API and `!tree`; **X8** the
mailbox sealed, its value in no journal entry nor log; **X9** Alice's account room answers `!help` (D68); **X10** a
cycle, a kind not allowed: refused, nothing written; **X11** three more nodes under the organisation by its alias, in
Alice's tree; **X12** `stroma rebuild`: 0 differences. The run's organisation is archived at the end. Result in
`<home>/state/import-last.json`; the last line is `RESUME IMPORT: n/m ok`.

For people testing by hand: `examples/import/acme.json` with the bench's accounts (see `docs/migration.md`), in the
daemon's container: `docker compose exec -T stroma stroma import --config /config/stroma.toml --file - < acme.json`
(add `--apply`).

## A developer's model on the bench (`--overlay`, MODEL series, oz-stroma-03)

A developer (Organyzm, on the Organyzm-on-Stroma bench) runs the bench with **their own model and settings** without
copying the bench: `bench/run.sh --conf <conf> --overlay <dir> --deploy` lays the files of `<dir>` over `bench/` of the
deployed copy (committed files only when `<dir>` is in a git tree; `.overlay-source` next to `.source-sha` says which).
What an overlay may hold:

| File of the overlay | Effect |
|---|---|
| `config/model.yaml` | the daemon's model (`[authz] model`), kinds included |
| `config/model.tests.yaml` | the tests of that model, played by the MODEL series |
| `config/stroma.patch.toml` | settings laid over the rendered `stroma.toml`, table by table, one line per key (`${NAME}` rendered first; `scripts/toml_patch.py`) |
| `config/import.json` | `{"kinds": {"task": "action", "folder": "project"}}`: the kinds the IMPORT series' files use, in that model's words; `"account": {"capability": "ai", "field": "api_key"}`: the space account its file carries (default the bench's mail, `smtp_url`) |
| `compose.overlay.yaml` | services of the developer's own (their capabilities, the fakes those talk to), merged with `compose.yaml` by every `docker compose` of the bench, restarted after each deployment; their data under `<home>/data/overlay` (erased by a reset) |
| `config/capabilities.toml` | the developer's capabilities: `[[capability]]` with `manifest` (relative to `bench/`), `url` (where the daemon calls it), `public_url` (optional), `[capability.oauth]` (optional, for a manifest with `[oauth]`: `authorize_url`, `token_url`, `client_id`; its client secret generated once, `<home>/run/capabilities/<name>/oauth_client_secret` for a fake provider of the overlay); each gets a signing secret (`<home>/run/capabilities/<name>/signing_secret` for its container), its manifest and its `[[capabilities.services]]` entry; a bench capability of the same name (e.g. `mail`) gives way (`scripts/overlay_capabilities.py`) |
| `hooks/before-up.sh`, `hooks/after-up.sh` | sourced by `install.sh` before the stack starts and once it is up (the variables and functions of `scripts/common.sh`): data directories, accounts or tokens of the developer's services |
| `series/<name>.py` | a series of the developer's own, run with `--series <name>` (any name that is not the bench's; it may import `bench`, `graph`, `authz` like the bench's series, and drive a person's verified device with `requests.run_client({"mode": "device", "user", "rooms", "root", "ns"}, users=(user,), on_phase=…)`: each phase `step` answers `{request: {action, input}}`, `{approve: call_id}` or `{end: true}`) |
| `site/` | a web client of the developer's (static files, e.g. Organyzm's app on Stroma), served at `https://app.<domain>` by the compose service `site` (nginx: an unknown path answers `index.html`, nothing cached); a `site/config.json.in` is rendered like the templates (`${STROMA_BENCH_DOMAIN}`…). Without it, that address says there is none. The client calls the API from that origin: the overlay's `config/stroma.patch.toml` adds it to `[api] cors_origins`. Its own series run from the developer's tree (Organyzm: `stroma/bench/run.sh --series app`) |

Organyzm's overlay lives in organyzm/organyzm (branch `stroma`): `stroma/bench/run.sh` assembles it and calls this
script (`STROMA_SRC` names the checkout of this repository). A model of other roles or kinds needs an empty bench:
`--deploy --reset` together copy the tree, erase the data and install once. On a bench deployed with an overlay, the
series written for this bench's model (GRAPH, AUTHZ, APPROVAL, SOCLE, …) do not apply: BENCH, IMPORT and MODEL do.

**MODEL series** (`series/model.py`, `--series model`; part of `all` where `config/model.tests.yaml` exists): the tests
file has the form of `models/default.tests.yaml` (tree, `second_parents`, roles, visibility, checks), plus `kinds` (the
kind of each node), `criterion` on checks and actions, and `actions` (calls through the write path with the status
expected: `done` 200, `held` 202, `denied` 403, `hidden` 404, `conflict` 409, or a list; `error`, `code`; `then`: the
asker's rights on the node the action answered, `[{permission, allowed, reason?}]`, e.g. the role a creator gets). People are
the bench's accounts (`@bob:acme.example` is Bob here); `$name` in an input is that node. The owners of the roots build
the tree through the API; then **M0** the file names the model the daemon runs; **M1** the tree, roles, visibility and
second parents written; **M2** `stroma authz compare`: 0 differences; **M3** every check from Postgres (`GET /can`);
**M4** every check asked of OpenFGA itself (the daemon's store, its latest model); **M5** every action; then one line
per criterion. Result in `<home>/state/model-last.json`; the last line is `RESUME MODEL: n/m ok`. A model that keeps
roles or visibility for devices (`device:`): the API holds those setup calls until the asker's own device confirms them
(202), and the series confirms them from there (**M1** counts them).

**A person's own device** (`series/devices.py`, oz-stroma-07): for the bench's setups and a developer's series, the
encrypted client's mode `device` (`requests-client.mjs`) as one person: `decide(person, call_ids)` approves held calls
(one `approval.decide` each, a structured request in her command room), `send(person, requests)` sends structured
requests; `held_for_device(status, body)` recognises an API answer held for the caller's own device. From another
machine (a developer's browser series): `ssh <bench> sudo python3 <home>/series/devices.py <user> decide <call_id>…`
prints `{"answers": …}`.

## Names on the shared network

Synapse and MAS are also on the server's `traefik` network, where another bench may have services called `synapse`
or `mas`: the bench network gives ours names of their own (`<STROMA_BENCH_NAME>-synapse`, `<STROMA_BENCH_NAME>-mas`),
and the configurations use them (found by stroma-04: the daemon reached the Organyzm bench's Synapse). The same for
Mailpit (`<STROMA_BENCH_NAME>-mailpit`), since capability-send-email joined the `traefik` network for its widget
(found by stroma-08); and for the daemon (`<STROMA_BENCH_NAME>-stroma`, in the registration and the capabilities'
call-back URL) and capability-send-email (`<STROMA_BENCH_NAME>-capability-send-email`), both on `traefik`, since the
second bench has them too.

## TRANSFER series (`series/transfer.py`, stroma-13): two servers

The one place where the bench federates (decision of 2026-12-08: a two-server bench for the transfer). The second
server is a copy of the Stroma bench with `bench/stroma2.conf` (same model, its own Synapse, MAS and Stroma; it takes the
Stroma bench's image when both run the same source); `STROMA_FEDERATION_PEERS` in each conf opens federation with the
other only (`federation_domain_whitelist`, the `federation` listener, the domain's `/.well-known/matrix/server`). Deploy
both, then run the series on the Stroma bench:

```
bench/run.sh --deploy --no-series && bench/run.sh --conf bench/stroma2.conf --deploy --no-series
bench/run.sh --series transfer
```

The people are the Stroma bench's; at the second server they are remote users, signed in to its Stroma with their
server's OpenID tokens. **T1** the two servers federated, each Stroma with its transfer key; **T2** on server 1 an
organisation (Alice owner, Carla guest), a team (Bob member) with a project, a folder, mail with its account on the
team, echo on the project, Alice's message in the organisation's room; **T3** refused: Bob exports it (not an owner),
nothing frozen; **T4** Alice exports it: a signed package (4 nodes, 3 old rooms, the journal, echo's data, mail's account
by its field name only), the organisation frozen (archived, room read-only); **T5** refused at server 2: the package
changed after signing, or a key not trusted, nothing written; **T6** dry run; **T7** `--apply` (same keys, recorded),
replayed without writing; **T8** the same rights: every person × node × permission answered by server 2 as by server 1
before the export; **T9** new rooms naming their predecessor, Alice joins over federation; **T10** receipt and close:
tombstones; **T11** history readable (Alice's message in the old room, the source's journal at server 2, echo's data);
**T12** the old branch read-only (message, new space and restore refused); **T13** rollback of a team exported from
below its organisation (Alice's role brought onto it): writable again; **T14** purge refused within the retention, then
`--now`: mail's account erased at the source; **T15** `stroma rebuild` at server 2: 0 differences. Result in
`<home>/state/transfer-last.json`. Not part of `--series all` (it needs the second server).

## REMOTE series (`series/remote.py`, stroma-13 part B): a parent held by the other server

On the same two servers as the TRANSFER series (deploy both first), with `[remote] refresh_secs = 5` and
`stale_after_secs = 30` (`config/stroma.toml.in`): `bench/run.sh --series remote`. **R1** the two servers and their
keys, the bench's `[remote]` settings; **R2** the servers of an organisation: refused to Bob (member), Alice (owner)
lists server 2, published in the organisation's room; **R3** offers refused: by Bob, to a server not listed; **R4**
Alice's offer of a child of the team (signed by server 1), refused at server 2 when changed or not trusted; **R5**
accepted at server 2 (a new team below the remote team), the link active on both sides; **R6** Bob (member of the team
on server 1) contributes to the child at server 2, is invited to its room over federation and joins it, Dan has no
right there; **R7** Dan made guest at server 1 sees the child within the delay, revoked he does not; **R8** a team of
server 2 moved below the remote team (refused to Bob, done for Alice); **R9** server 1's Stroma stopped: an acceptance
then is `parent_unreachable`, nothing written; Bob refused on the child past the threshold and out of its room; back
when it restarts; **R10** the link removed at server 1 (declared on one side only): Bob refused at the next pass;
**R11** an offer withdrawn before it is accepted: `refused_by_parent`, nothing written; **R12** `stroma rebuild` at
server 2, `stroma remote list` on both sides. Result in `<home>/state/remote-last.json`. Not part of `--series all`.

## One server, ready for more

Apart from the TRANSFER and REMOTE series (above), the bench runs one homeserver per bench and tests neither federation nor
encryption. Nothing assumes it:
names come from `bench.conf` (a second bench is another copy with another name, domain, home, ports and lock:
`oz-stroma.conf`),
the daemon gets `server_name` and `homeserver_url` separately, and `stroma register` takes the
server name as an argument.

## MCP series (`series/mcp.py`, stroma-10)

A scripted MCP client (Python, no model) acts as Eve, Bob's agent, through `https://stroma.<domain>/_stroma/mcp` as a remote
client would; Bob's device is the node client of the REQUESTS series in mode `mcp`, which stops at each phase for the
script. Alice owns the run's tree (MCP > Website with tickets, Intranet), Bob is a member. **M1** discovery (401 with
`resource_metadata`, both metadata documents); **M2** OAuth 2.1 through MAS (registration, PKCE, MAS's sign-in pages, code,
token, whoami as Eve); **M3** token exchange of Eve's OpenID token, a forged one refused; **M4** Bob delegates from his verified
device (tickets.*, space.create, role.* on Website), **M4b** the same grant through the API waits for his device; **M5** the
tools follow the delegation (no account.*, approval.decide, member.vouch, delegation.*); **M6** tickets_open done in Bob's
name with the agent; **M7** access.request (not delegated) held for Bob; **M8** Bob approves from his device, **M8b** get_call
says done; **M9** space.create under Intranet (outside the node) held; **M10** role.grant owner refused (beyond Bob's rights);
**M11** account.connect and approval.decide denied, the secret never journaled; **M12** Dan, a registered agent without
delegation, acts for nobody; Eve's API session refused by MCP, her MCP token by the API; **M13** revoked: refused; **M14** a
40 s delegation: done within, refused after; **M15** Postgres (delegations, `actor_agent`); **M16** refresh token rotated.
Result in `<home>/state/mcp-last.json`; the last line is `RESUME MCP: n/m ok`.

MAS gets a static client for Stroma (`config/mas.yaml.in`, secret `STROMA_MCP_MAS_SECRET` generated by install.sh); Eve stays in
`[agents] users` (the fallback) for the APPROVAL series and people testing by hand.

## CHANNELS series (`series/channels.py`, stroma-20) and DISCORD-REAL (`series/discord_real.py`)

CHANNELS drives two fake services of the daemon (`fake`, `fakehost`, `[channels]` of config/stroma.toml.in) through their
routes behind `STROMA_CHANNELS_FAKE_TOKEN`: K1-K9 (linking, `!relier`, encrypted nodes, guests, the agent, private
conversations, unlink and archive, entries, hosts and private places), see the series' docstring.

DISCORD-REAL (`bench/run.sh --deploy --series discord`) drives the Discord adapter against the real Discord with a test
bot in a test server. It runs only when asked by name (never in `all`, never at night) and is skipped without the
operator's file: `STROMA_BENCH_DISCORD_ENV` (default `~/.config/stroma-test/discord.env`; `APP_ID`, `BOT_TOKEN`,
`GUILD_ID`, `CLIENT_SECRET` optional; never committed) is sent to `<home>/discord.env` (root only) by that deployment and
removed by any other one, so the bench's bot leaves the gateway at the next deployment. scripts/install.sh then adds an
account `discord`: the token as a secret file, the server in `hosts` (attached without an installation: the bench's way
while no client secret is given), confined to the category `stroma-test` (the server may be shared: nothing made, moved
or heard outside it), commands declared in that server only, and `test_person_prefix = "[stroma-test] "` (a webhook of the
series plays a person of Discord). **R1** gateway ready, intents, commands of the server only; **R2** the server attached
(Bob refused); **R3** `channel.create_place`: a private channel, its overwrites read back from Discord, announced;
**R4** Alice's Matrix message by the webhook under her name, the bot's own message not copied back; **R5** a plain webhook
ignored, the test person a guest, her call of the agent neutralized; **R6** Eve's answer edited in place; **R7** unlink and
archive (read-only, still hidden, kept in the category). At the end it deletes what it made: its channels (their webhooks
with them), the category when empty, the server's commands, the host. Result in `<home>/state/discord-real-last.json`.
