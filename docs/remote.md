# Remote nodes: a parent held by another Stroma

One Stroma holds one graph on one Matrix server (it is an application service: it creates rooms on its own server
only). A **remote link** ties a node of this graph to a **parent held by another Stroma**: a region, a service or a
partner runs its own server, and its spaces still sit below the organisation's, with the rights that come down from it.
Each Stroma answers only for what it holds:

- the **parent's Stroma** says who holds which role on the parent (and above it), and to which servers its organisation
  lets them go;
- the **child's Stroma** applies those roles on the child, with a bounded delay, and refuses them when the parent stops
  answering.

The link is declared **on both sides**, each signed with its Stroma's transfer key (the Ed25519 key of
[transfer.md](transfer.md), `[transfer] signing_key_file`). The people keep their accounts on any server: identifiers are
full Matrix IDs everywhere, and a person of the parent's server is invited to the child's rooms over federation.

The commands run next to each daemon, like `stroma import` and `stroma export`: each side is driven by its operator for
a person (`--as`), whose rights are checked on that side.

## The steps

| Where | Command | What it does |
| --- | --- | --- |
| parent | `stroma remote servers --node <root> --add <server> --key <its transfer key> --as <@owner>` | lists a server of the organisation (an owner of the root only); `--remove <server>`; without option, the list |
| parent | `stroma remote offer --parent <ref> --server <server> --as <@owner> [--node <child key>] [--ttl <s>] [--out <file>]` | the parent's half: a signed offer (an owner of the parent only, to a listed server only) |
| child | `stroma remote accept --offer <file \| -> --trust <parent key> --as <@person> (--name <n> --kind <k> \| --node <ref>)` | the child's half: a new node below the remote parent, or one of this Stroma's moved below it |
| both | `stroma remote list` | the links of this side, their state, last answer, error, roles received |
| both | `stroma remote unlink --link <id> --as <@owner>` | removes the link on this side (an owner of its node here) |
| child | `stroma remote sync` | one pass of what the daemon does every `refresh_secs` |

All take `--config <daemon.toml>` (or `STROMA_CONFIG`) and print JSON; exit code 0 when done, 1 when refused (with
`refused` or `status` and `reason`), 2 when the command itself is wrong. Each write is journaled in `action_calls`
(`graph.remote.servers`, `.offer`, `.accept`, `.link`, `.unlink`).

## The servers of an organisation

An owner of a root lists the other servers that may hold spaces of its organisation, each with the public key of its
Stroma (`stroma transfer key` there). The list is published in the root's room (state event
`<EVENT_NS>.servers`, `{"servers": [{"server", "key"}]}`). A link is offered only to a listed server, and the
key listed is the one the parent's Stroma checks on everything that server signs for the link.

## Offer and acceptance: each side writes its half

1. **Offer** (parent): refused unless `--as` is an owner of the parent, the parent is not archived and the server is
   listed. The offer `stroma.remote.offer.v1` names the parent (server, key, name, kind), the kinds it takes below it,
   the parent's Stroma public URL (`[api] public_url`), the child's server, `create` or `move` (with the child's key),
   who offered and when it expires (`--ttl`, default one hour); signed by the parent's Stroma. Recorded `offered`.
2. **Acceptance** (child): the offer is checked — signed by a key trusted here (`[transfer] trusted_keys`, `--trust`),
   addressed to this server, not expired, not used before, a kind the parent takes. To **create**: a new node of that
   kind, with no local parent (its creator becomes its owner here, as for any root). To **move**: a node of which
   `--as` is an owner here, with one local parent at most, which it leaves (its subtree follows).
3. The child's Stroma then asks the parent's to **confirm** (`POST <url>/_stroma/remote/v1/confirm`,
   `stroma.remote.confirm.v1` signed by the child's Stroma). The parent checks its half: the offer still open, signed by
   the key listed for that server, the kind allowed below the parent, the parent not archived; it records the link
   `active` with the child's key and answers `stroma.remote.confirmed.v1`, signed.
4. The child's write (node, link, journal) is one transaction **committed only once the parent confirmed**.

The acceptance always says how it ended (`status`):

| status | meaning |
| --- | --- |
| `done` | linked on both sides |
| `refused` | refused here (signature, server, expiry, kind, rights): nothing written, nothing asked |
| `refused_by_parent` | the parent refused its half (offer withdrawn or expired, signer not listed…): nothing written here |
| `parent_unreachable` | the parent's Stroma did not answer: nothing written here; the offer expires there |
| `child_failed` | the parent linked it but the write here failed: remove the link there (`stroma remote unlink`) |

## The rights that come down

Every `[remote] refresh_secs` the child's daemon asks each parent of its active links (`POST <url>/_stroma/remote/v1/roles`,
`stroma.remote.ask.v1`, signed). The parent answers only a child linked there (link `active`, signed by the key declared,
same nodes, clock within ten minutes), with `stroma.remote.roles.v1`, signed: for each person, the strongest role given on
the parent or above it that holds one level below (a role of `scope: here` does not come down).

The child's Stroma checks the signature against the key of the offer, then writes those roles on the child node as
ordinary roles marked as the link's (`role_grants.call_id = remote:<link>`): the same decisions (`/can`, OpenFGA), the same
invitations and removals in the rooms (over federation for people of other servers) as for a role given here. A role
given here on the child wins over the one that comes down; a role unknown to this Stroma's model is skipped (reported).

**Bounded delay.** A change at the parent reaches the child within `refresh_secs` (plus the rooms' projection).
**Threshold.** Without a valid answer for `stale_after_secs`, the roles that came down are withdrawn (refused; out of the
rooms), and come back at the next valid answer. When the parent **refuses** (the link removed there: declared on one
side only), they are withdrawn at once.

## Configuration

```toml
[transfer]
signing_key_file = "/run/secrets/stroma_transfer_key"   # signs offers, confirmations, requests and answers
trusted_keys = []                                       # parents whose offers are accepted here (or --trust)

[api]
public_url = "https://stroma.example.org"               # named in this Stroma's offers: children reach it there

[remote]
refresh_secs = 30          # how often a child asks its parents
stale_after_secs = 300     # without a valid answer for that long, their roles are withdrawn
timeout_secs = 10          # one request to the other Stroma
```

The two routes (`/_stroma/remote/v1/roles`, `/_stroma/remote/v1/confirm`) are served by the daemon next to its API, with no
session: each request is signed. Without a transfer key a Stroma neither offers nor accepts, and its daemon does not
ask.

## Not yet

- Each side is driven by its operator for a person (`--as`); the list of servers written from the owner's verified
  device, and offers as actions of the write path, come with the transfer asked from a device (D166 (b)).
- The parent's visibility (internal, public) does not come down: the child's own visibility applies.
- The child's room is not added to the parent's space (`m.space.child` across servers).
- A node keeps one remote parent; a remote child cannot be moved back below a local parent (`stroma remote unlink`
  leaves it a root).
- The parent's Stroma is not told when a child unlinks; its link stays `active` until its owner removes it.
