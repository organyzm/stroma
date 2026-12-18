# Requests from devices (stroma-requests)

A request is an end-to-end encrypted message from one of the person's devices, in their **command center**
with Stroma. The homeserver relays it, can delay or drop it, but cannot write it: Stroma checks where it came from
before anything runs, with the keys Matrix already manages (decision 3: "do not trust the server, by Matrix").

## Stroma's device

- `@stroma` stays device-less in the rooms of spaces (D4). Requests reach **`@stroma_device`**, an account of the
  application service's exclusive namespace (`[requests] device_localpart`), whose single device is the only member
  of Stroma that receives room keys, and only in command centers.
- The device is created without a password, **MSC4190**: `stroma register` writes `io.element.msc4190: true`; the
  daemon registers the account (`inhibit_login`), creates the device (`PUT /devices/{id}`) and sends each request
  of the device with the `as_token` and `?user_id=…&device_id=…`. matrix-sdk talks to a loopback proxy of the
  daemon that adds them (its own random token in front; the `as_token` never reaches matrix-sdk).
- Crypto store: SQLite under `[requests] store_path` (passphrase `store_passphrase`), with the device ID. A new
  store is a new device and a new identity (cross-signing bootstrapped by the application service, no interactive
  authentication): people verify Stroma again.

## The command center and Impulse (stroma-16)

Each person has **two encrypted rooms** with Stroma's device, both created by `@stroma_device` (`m.room.encryption` with
`rotation_period_msgs: 1`: a new Megolm session for each message), the person invited, `is_direct`:

- the **command center** (`[requests] room_name`, default "Command center"): where they launch actions. It carries the
  widgets (state written by the device, its creator): the Tree, **Actions** (the generic form of every action), the
  widgets of the capabilities and of the received actions;
- **Impulse** (`[requests] impulse_name`, default "Impulse"): the approvals asked of them and their news (a role
  received, an action done, a request waiting since…). A decision is a reply there, or the answer to the poll that
  follows each request. Impulse takes no command.

Both are opened when the person **receives a role** in an organisation (and Impulse tells them who gave it), or on
demand: a direct message to `@stroma` answers with the link to the command center (below). An app may open its own
room with Stroma's device (a direct invite): the device joins and the room is that person's command center.

- Only the person the room belongs to is heard; only encrypted messages are accepted.
- A request is a text command (`!create project Homepage under "Website"`, `!` optional, a space's name accepted
  where a node is expected when exactly one visible space has it), or a structured message: an `m.room.message` whose
  content holds `EVENT_NS.request.v1` `{ id, action, input }` or `EVENT_NS.vouch.v1` `{ node, user_id, master_key }`,
  with a text body for other clients. The answer is a notice in the same room with `EVENT_NS.response.v1`
  `{ request_id, status, code?, reason?, call_id?, node?, output?, replay? }`.
- `!adopt <room> <kind> [under <node>]` runs here too (it walks the room and its children, `space.adopt` for each).
- Each message is handled in a task of its own, one at a time per room: a long request (the whole tree of a large
  organisation) never holds the device's sync.

### The form: a thread of questions

A command that misses required fields (`!create`, `!create project`) is not answered "usage: …": Stroma opens a
**thread** on it and asks what is missing, **one question per message**, in the order of the action's schema:

- a choice (an `enum`, a boolean) comes with a **poll** (MSC3381, encrypted like every message here); it may also be
  written; a space is written by its name or its id;
- a **secret** (a `writeOnly` field) is never asked in a message: Stroma sends a **one-time link** to its own page,
  `/_stroma/secret/<token>` (served by the daemon on the API's origin: the person, the action, the field, 10 minutes,
  once; only its SHA-256 is kept). The value posted there is sealed at once in the form, the command center confirms
  without it, and the form goes on; a secret written in the thread is refused;
- a **package** (`upload` of `action.create` / `action.update`) is a zip sent in the thread, or files one by one
  then `done` (`action.toml` and the JSON files at the top, the others under `widget/`), stored as an upload of
  the person, checked like any package;
- then a **recap**, confirmed by a reply (`yes`, `oui`…) or its poll; `cancel` drops the form.

Every answer, poll response included, is checked by rule R3 like a request; the confirmation is the request that runs
(its event ID is the request ID). Forms live in the daemon's memory for 30 minutes: a restart drops those in progress.
The thread is the reference form (Element X and every client); the **Actions** widget is the same form for Element Web.

A poll shows the labels the schema gives (`x-labels`: `{"organyzm": "Organisation › Team, Folder or Project ›
Deliverable › Task"}`) and asks the field's `title`.
`x-hidden` lists values the schema accepts but the poll does not offer (Stroma fills them: the setup's kinds `model`).

### The setup: a questionnaire in Impulse

At the first start of an instance whose administrator named owners (`stroma init --owner`, `[setup] owners`), Stroma
opens each owner's command center and Impulse, then, in **Impulse** (stroma-17):

1. a message says what happens, in plain sentences; its **thread** is the questionnaire: first the list of the actions
   the organisation will have, by category (for information: nothing to install), then the questions of the setup's
   form, the organisation's **name** (a reply) and its **kinds** (a poll, with their hierarchy);
2. Stroma's device asks the owner to **verify** it: a verification request in a direct room they share (Element shows
   it; the emojis are also on the verification page, where a human confirms them). Asked again every 10 minutes while
   not verified, six times at most (clients ignore a request older than 10 minutes);
3. the last answer proposes the setup (no recap to confirm in the thread: the proposal is the recap), which waits for
   one of the owners: its request and its poll come to every owner's Impulse ([approval](approval.md#the-setups-approval-stroma-17)).

A form opened by Stroma itself (`Processor::open_form`, `DeviceHandle::start_form`) is answered like any other, in the
thread, before Impulse's rule "decisions only". The questionnaire waits 30 days; a restart of the daemon sends it again
(unless a setup already waits for its approval). Once spaces exist (the setup done, or an organisation made without it),
it is no longer offered.

## Rule R3

(oz-confirmations) R3 is unchanged: a device-only action runs only from a checked device, and a decision on a call of
level `device` comes from a verified device. A second level, `server`, exists for decisions only, on what the model
marks `confirm: server` (never a device-only action): see [approval](approval.md#levels-of-agreement-oz-confirmations).


At the moment of each request (spike 2026-12-04, Q1 and Q4), both:

1. **the message**: decrypted with a Megolm key received by Olm from the sending device (not imported, forwarded,
   restored from backup or shared in a key bundle), from a device its owner had signed, sender matching;
2. **the current state**, asked again of the homeserver: the device is signed by its owner's master key now, that
   key is the one Stroma trusts, unchanged since, not in "verification violation".

| `[requests] identity` | First trust in a master key | From |
|---|---|---|
| `verified` (default) | emojis compared on the verification page, or the vouch of a verified owner | the start |
| `tofu` | pinned on the first accepted request (`request_identities`) | the second request |

Refusal codes: `not_encrypted`, `undecryptable` (after 90 s without the key), `key_imported`, `key_forwarded`,
`device_unsigned`, `device_unknown`, `sender_mismatch`, `identity_changed`, `identity_unverified`, `no_identity`.
A refused request never reaches the write path; it is in `request_log`.

## Verifying Stroma

The person starts **Verify** on the member Stroma of their command center (Element: emojis). Stroma's device
accepts; its emojis appear on **`/_stroma/verify`**, served by Stroma over HTTPS, signed in with a code of the
Stroma host (`[requests] verify_code_file`, HTTP Basic, user `stroma`), never a Matrix token. A human compares
and clicks "They match" there; Stroma never confirms by itself nor on a Matrix message (an impostor device in the
person's account would see the same emojis). Done: Stroma's user-signing key signs the person's master key.
QR verification is not offered yet (see ECARTS).

**Vouch** (`member.vouch` `{ node, user, master_key }`): an owner whose identity Stroma verified, from their
command center, attests a person's master key they checked out of band. The model asks `manage` on the node; the key
must be the one Stroma sees for the person now (else nothing is verified).

The page also shows Stroma's own keys, a person's identity as Stroma sees it (`GET /_stroma/verify/identity?user=`)
and imports exported room keys (`POST /_stroma/verify/room-keys`): what such keys decrypt is refused by R3.

## Lifecycle, journal, idempotence

received → refused (R3, names) | the call (`Pipeline::call`, actor with `proof: {via: device, device, identity}`)
→ done | held | failed (refused by the model, denied, invalid) → the answer, encrypted.

- `request_log`: one row per (person, request ID): the structured `id`, or the event ID. A replay gets the stored
  answer (`replay: true`) and runs nothing; a request still running is never run twice.
- `action_calls.actor_proof`: the device proof of each call (NULL for calls the server vouches for).
- A line in the room of the space concerned (the first node the call names, else the node it made), from `@stroma`:
  who, the action, the outcome, the call ID and the device, with `EVENT_NS.call.v1`; never the input. Rooms of
  encrypted kinds get none (`@stroma` has no device there).

## Decisions on held calls (stroma-06)

An approval is a request like the others, the action `approval.decide`, device-only in `stroma/default`: in Impulse
(stroma-16), a reply `approve` / `reject` (`yes`, `oui`, `no`, `non`…) to the message where Stroma's device asked, the
answer to the poll that follows it (`approve|<call>`, `reject|<call>`), the same words with the call ID, a bare word
when one call only waits for this person, or a structured `EVENT_NS.approval.v1` (from any room of the person). The core
then requires a verified identity (not `tofu`), a person (accounts of `[agents] users` are agents) and the right
`by`; see `approval.md`.

## The direct message with @stroma (D13 reversed, stroma-16)

There is one command center. Commands written in a direct message with `@stroma` (or in a command room of the past,
opened before stroma-16 or imported, D68) are **never run**: the homeserver alone would vouch for their sender. The
answer links to the person's command center, opened (with Impulse) if needed. A structured request sent there is
answered `refused`, code `unencrypted`. `Proof::Server` stays for the API and the widgets (an OpenID token checked
with the person's homeserver).

The model's `device:` list names the actions that run only from a checked device; a Gate of this crate holds them
for other callers until the person confirms from their device (a sub-call a capability makes with the bounded token
of a call sent from the device counts as checked, D123: `Proof::Carried`, never for `approval.decide` nor
`member.vouch`). `stroma/default`: `device: [member.vouch]`.

## Federation (designed for, not tested)

A person of another homeserver has their devices and cross-signing keys fetched through federation by our
homeserver; the same rule applies (the remote server could hide a change for a while, never forge a signature).
Full Matrix IDs everywhere; nothing assumes a local account.
