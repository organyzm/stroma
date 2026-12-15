# Security and its limits

What Stroma guarantees, against whom, and what it does not. Read it before you trust Stroma with an organisation.

> Stroma is in early development and has had **no independent security review**. The guarantees below are what the
> code is designed and tested to hold (unit tests and the [test bench](../bench/README.md)), not an audit.

## Who is trusted

| Party | Trusted for | Not trusted for |
|---|---|---|
| **The Stroma host** (daemon, its Postgres, its secrets) | everything Stroma does: Postgres is the source of truth, the `as_token` acts as the creator of every room Stroma made | nothing: Stroma does not protect an organisation from its own operator |
| **The homeserver** | who a person is when it vouches for them: an OpenID token, an unencrypted command | the requests the model keeps for devices, and approvals: it can delay or drop them, never forge them (rule R3) |
| **People's devices** (cross-signed, verified) | requests from their command center | |
| **Capabilities** (your HTTP services) | their answer, and the secrets of the accounts they are given | calls outside their manifest's `calls` |
| **Agents** | nothing of their own: they act as the person, within the delegation | approvals, secrets, delegations |

## What Stroma guarantees

**One write path.** Every action, built-in or a capability's, from any entry (API, SDK, command line, Matrix command,
widget, MCP agent, approval) goes through the same pipeline: catalog, input schema, kinds, the model's Authorizer, the
Gates (device, delegation, capability, approval), the executor, the journal. Every call is journaled, refused ones too
([architecture](architecture.md)).

**Rules no model overrides** ([authorization](authz.md)): a root always keeps an owner; nobody grants a role they do not
hold; a delegation never exceeds the delegator's rights; an agent never approves; every request is recorded.

**Requests the server cannot forge**, with `[requests]` on ([requests](requests.md)). A request in a person's encrypted
command center runs only if, at that moment, it was decrypted with a key received from the sending device (not imported,
forwarded or restored), that device is signed by the person's master key, and that key is the one Stroma trusts and has
not changed. With `identity = "verified"` (emojis on Stroma's own HTTPS page, or the vouch of a verified owner) this
holds from the first request; with `tofu`, from the second (the first key comes from the server).

**Approvals** ([approval](approval.md)): a held call is decided only by a person (never an agent, never a flow), from a
device Stroma verified (never the server's word; a `tofu` pin only when the deployment says `[approval] identity =
"tofu"`), who holds the right now, before the deadline; it then runs at most once, after the request is checked again.
A proposal (`ask` lower than the right it needs, or a `request` entry) never runs on the proposer's authority: it
waits, and runs with the approver's.

**Invitations by e-mail** ([authorization](authz.md)): an invitation keeps a fingerprint of the address and the hash of
a one-time link, never the link itself; the token is write-only (never journaled, never answered back), works once,
expires, and stops working when who invited loses the right to give that role. A kind `share: false` (a personal space)
refuses roles to others, invitations, entries and any visibility but `private`.

**Private outputs**: a capability action declared `output = "private"` answers the caller only; the journal and any
room see `{"private": true}`, and such a call is never held for an approval (denied instead).

**Nothing runs from an unencrypted message** (stroma-16). A command written in clear in a direct message with
`@stroma` is answered with the link to the person's command center; a structured request there with the code
`unencrypted`. Neither is run.

**A secret never travels in a message.** A form that reaches a `writeOnly` field sends a one-time link to Stroma's
own page (`/_stroma/secret/<token>`: one person, one action, one field, 10 minutes, once; only its SHA-256 is kept,
no script on the page, no referrer); the value is sealed in the daemon's memory until the person confirms the form
from their device, then journaled `[secret]`.

**Stroma reads none of your discussions.** `@stroma`, member of every room of the tree, has **no device**: it never
receives their keys. Stroma's only device, `@stroma_device`, is in command centers only. Nothing reads the messages of a
space's room; a capability declaring `reads = ["messages"]` is refused in encrypted rooms by default.

**Secrets** (capabilities' accounts) are write-only: sealed in Postgres (ChaCha20-Poly1305, a key outside the database),
journaled as `[secret]`, never answered back by any route, refused in Matrix messages, never held for approval, never
given to an agent ([capabilities](capabilities.md)).

**Capabilities** receive signed calls (HMAC-SHA256, five-minute window) with a call ID that stays the same on retries;
the token a call carries is bounded to the actions its manifest declares and lives a few minutes.

**Sign-in.** OpenID tokens are checked with **the person's own homeserver**, never assumed local; API sessions are
bearer tokens (no cookies); widgets run on their capability's own origin, CORS answered for those origins only
([widgets](widgets.md)).

**Agents** ([agents and MCP](mcp.md)): an agent has its own account; each call is authorized as the person, at every
call, then checked against a live delegation the person sent from their device. MCP tokens (OAuth 2.1, PKCE S256 only,
one hour) are valid on `/_stroma/mcp` only, and API sessions are refused there.

### Channels (stroma-20)

- A person's outside account writes in her name only after she signed in at the authentication service **and** confirmed
  `identity.bind` from her own verified device: someone who tricks her into opening his linking link cannot write as her
  without that confirmation. The session the connector keeps is a device of hers ("<Channel> (connector)"), sealed in
  Postgres (ChaCha20-Poly1305, bound to its row), never journaled, never readable back; she ends it from her devices or
  with `identity.unbind`.
- A space of an encrypted kind is never connected. People of a connected place who are not members see everything said
  in the space's room: the page of choice counts them before linking; they enter as guests (no right).
- signal-cli (GPL-3.0) runs as its own process, reached over a socket; it is never linked into the daemon (AGPL-3.0).
- The fake channels' routes (tests) answer only with their token; a production configuration has no fake account.

## What Stroma does not guarantee

**Against a malicious homeserver, only device-only actions and approvals hold.** The homeserver can mint OpenID tokens
for its own users: whatever a person may do through the API or a widget, their server can do in their name. `stroma/default` keeps `member.vouch`, `approval.decide` and
`delegation.grant` for devices; add `role.*`, `space.set_visibility` and `member.*` (`device:` in your model) once
your people use clients that send requests from a device. The homeserver can also delay or drop any request, hide a
change of keys for a while, and sees the metadata (who talks to Stroma, when).

**The structure is not secret from the homeserver.** Spaces, names, kinds, links and memberships are state events, never
encrypted: the homeserver's administrators see the whole tree. Only messages in encrypted rooms are hidden.

**The Stroma host is trusted.** Whoever holds the `as_token`, Postgres or the daemon's host controls every room Stroma
created and every decision. The key sealing secrets lives on that host too: sealing protects a stolen database dump,
not a compromised host.

**Proofs convince Stroma, not a third party later.** Rule R3 convinces those who received the request. Matrix
encryption is deniable: Stroma cannot prove to an outsider, afterwards, that a person sent a request. Witnesses (level 2)
and portable proofs (level 3, waiting for MSC4080 or MLS) are not implemented.

**Federation and encryption: designed for, not tested.** Nothing in the code assumes a local account, server or
unencrypted room, and unit tests check it; but no test runs people of another homeserver, an encrypted kind, or several
servers. A remote homeserver could delay or hide what our server learns of its users' keys.

**`@stroma` has no device**, by design: in rooms of encrypted kinds Stroma writes no journal line and cannot read
anything, and nothing in Stroma depends on reading them.

**Agents act freely inside their delegation.** A delegation bounds where and what; within it, an agent misled by what it
reads (prompt injection) can do whatever was delegated, as the person. Keep delegations narrow and short, and mark
sensitive actions `approval: { when: agent, by: self }`.

**Capabilities are your code.** Stroma checks who may call them; what they do with the account they receive, and the
truth of their answer, is theirs. A capability's widget runs in the person's client with their OpenID token for Stroma.

**Invitations reveal the address to the journal.** The invitation keeps only a fingerprint, but the address is in the
input of `member.invite` and in the e-mail capability's call, both journaled. Stroma does not know the addresses of
Matrix accounts: the link (sent to that mailbox only) is the proof, the address a guard against a forwarded link.

**`tofu` trusts the first key the server gives.** With `[requests] identity = "tofu"` or `[approval] identity =
"tofu"`, a homeserver that lies on a person's first encrypted request can pin its own key for them.

**Not there yet**: QR verification (emojis only); Client ID Metadata Documents for MCP clients (dynamic registration
only); creation of agent accounts by Stroma (the operator creates them); rate limiting of its own (put it in your reverse
proxy); API sessions live until their lifetime ends (`[api] session_ttl_secs`, 12 hours) even if the Matrix token is
revoked.

## Recommendations

- `identity = "verified"`, and extend `device:` in your model as soon as your clients allow it.
- Keep `/_matrix/app/` and the capabilities' action URLs on a private network; only widgets' files need to be public.
- Never give the `as_token` to an agent's runtime: the operator exchanges the agent's OpenID token and hands over the
  MCP token (one hour), or the agent uses an ordinary account of its own (`agent.register`).
- Back up the secrets and the crypto store with Postgres ([operations](operations.md)); keep the `as_token` like a
  private key.
- Use witnesses accounts on another homeserver when level 2 lands; until then, approvals rely on Stroma's checks.

Report a vulnerability privately, never in a public issue: see [SECURITY.md](../SECURITY.md).
