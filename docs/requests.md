# Requests from devices (stroma-requests)

A request is an end-to-end encrypted message from one of the person's devices, in their **encrypted command room**
with Stroma. The homeserver relays it, can delay or drop it, but cannot write it: Stroma checks where it came from
before anything runs, with the keys Matrix already manages (decision 3: "do not trust the server, by Matrix").

## Stroma's device

- `@stroma` stays device-less in the rooms of spaces (D4). Requests reach **`@stroma_device`**, an account of the
  application service's exclusive namespace (`[requests] device_localpart`), whose single device is the only member
  of Stroma that receives room keys, and only in command rooms.
- The device is created without a password, **MSC4190**: `stroma register` writes `io.element.msc4190: true`; the
  daemon registers the account (`inhibit_login`), creates the device (`PUT /devices/{id}`) and sends each request
  of the device with the `as_token` and `?user_id=…&device_id=…`. matrix-sdk talks to a loopback proxy of the
  daemon that adds them (its own random token in front; the `as_token` never reaches matrix-sdk).
- Crypto store: SQLite under `[requests] store_path` (passphrase `store_passphrase`), with the device ID. A new
  store is a new device and a new identity (cross-signing bootstrapped by the application service, no interactive
  authentication): people verify Stroma again.

## Command rooms

- `!secure` in the direct message with `@stroma` (and the welcome of a new direct message) opens one: created by
  `@stroma_device`, `m.room.encryption` with `rotation_period_msgs: 1` (a new Megolm session for each message),
  the person invited, `is_direct`. A person may also invite `@stroma_device` to a direct message themselves.
- Only the person the room belongs to is heard; only encrypted messages are accepted.
- A request is a text command, as in the direct message (`create project Homepage under "Website"`, `!` optional,
  a space's name accepted where a node is expected when exactly one visible space has it), or a structured message:
  an `m.room.message` whose content holds `EVENT_NS.request.v1` `{ id, action, input }` or `EVENT_NS.vouch.v1`
  `{ node, user_id, master_key }`, with a text body for other clients. The answer is a notice in the same room
  with `EVENT_NS.response.v1` `{ request_id, status, code?, reason?, call_id?, node?, output?, replay? }`.

## Rule R3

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

The person starts **Verify** on the member Stroma of their command room (Element: emojis). Stroma's device
accepts; its emojis appear on **`/_stroma/verify`**, served by Stroma over HTTPS, signed in with a code of the
Stroma host (`[requests] verify_code_file`, HTTP Basic, user `stroma`), never a Matrix token. A human compares
and clicks "They match" there; Stroma never confirms by itself nor on a Matrix message (an impostor device in the
person's account would see the same emojis). Done: Stroma's user-signing key signs the person's master key.
QR verification is not offered yet (see ECARTS).

**Vouch** (`member.vouch` `{ node, user, master_key }`): an owner whose identity Stroma verified, from their
command room, attests a person's master key they checked out of band. The model asks `manage` on the node; the key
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

An approval is a request like the others, the action `approval.decide`, device-only in `stroma/default`: a reply
`approve` / `reject` (`yes`, `oui`, `no`, `non`…) to the message where Stroma's device asked, the same words with the
call ID, a bare word when one call only waits for this person, or a structured `EVENT_NS.approval.v1`. The core
then requires a verified identity (not `tofu`), a person (accounts of `[agents] users` are agents) and the right
`by`; see `approval.md`.

## The model and the unencrypted direct message (D13)

Commands in the direct message with `@stroma` keep working; the homeserver vouches for their sender
(`proof` absent). The model's `device:` list names the actions that only run from a checked device; a Gate of
this crate denies them to other callers, the Authorizer is unchanged (a sub-call a capability makes with the bounded
token of a call sent from the device counts as checked, D123: `Proof::Carried`, never for `approval.decide` nor
`member.vouch`). `stroma/default`: `device: [member.vouch]`.
Recommended once every client sends requests from a device (the SDK, 09): `[role.*, space.set_visibility, member.*]`.

## Federation (designed for, not tested)

A person of another homeserver has their devices and cross-signing keys fetched through federation by our
homeserver; the same rule applies (the remote server could hide a change for a while, never forge a signature).
Full Matrix IDs everywhere; nothing assumes a local account.
