# Human approval (stroma-approval)

A sensitive action waits for someone who holds the right. The **core** (stroma-actions) keeps the suspended call
and its invariants; a **flow** (stroma-approval) orchestrates the wait: who is asked, reminders, delays. A flow can
be replaced without touching the security; it never makes a decision (decision 8).

## Which actions wait

The model lists them under `approvals:` (`models/default.yaml`; none in `stroma/default`):

```yaml
approvals:
  space.archive: {by: manage}                               # an owner approves
  mail.send: {by: manage, params: {expire_after: 3d}}         # shorter deadline for this action
  github.createIssue: {by: self, when: agent}               # an agent's call waits for its person
  space.set_kind: {by: manage, flow: acme/two-owners}         # another flow (a file of [approval] flows)
```

- `by`: a permission of the model, held on the call's node (its target in the role `node`, else its first
  target), or `self`: the person the caller acts for (an agent's user), or `owners` (stroma-17): one of the owners the
  administrator named at installation (`[setup] owners`, `stroma init --owner`). A call `by: owners` **always waits**,
  even when an owner asks it: the setup (`instance.setup`), `flow.create` and `model.set` are approved explicitly, by
  one owner, from a verified device; without owners named, they are refused.
- `when`: `always` (default) or `agent` (only calls made by an agent).
- A **person who already holds `by`** runs at once (Lea is her own approver). **An agent always waits**, even
  for an action its person could run: an agent never approves.
- A capability's manifest declares `approval` the same way, per action (`capabilities.md`); the daemon adds it to the
  rules. When the model also names that action, the model's rule wins (the operator over the developer).
- **Ask lower than run** (`ask`, `on`; oz-stroma-02): `role.grant: {by: grant, ask: contribute}` lets who holds
  `contribute` on the target `on` (default `node`) *propose* the call without holding what it asks (the
  Authorizer answers `Propose` instead of refusing); the call always waits (a proposal never runs on the proposer's
  authority: without a Hold it is refused) and, once approved, **runs with the authority of who approved it**: the
  Authorizer checks the approver for every right the call asks (e.g. "nobody grants a role they do not hold" on the
  approver), the executor acts as the approver, and the output says `authority` and `proposed_by`; the journal keeps
  the proposer as the caller. The other rules still hold for the proposer (a member proposes no more than member).
- **A joint call** (`on` naming another target than `node`, oz-stroma-12): the approvers hold `by` **on that target**
  (the Gate and the pipeline hold the call there), and the approver's authority covers **that target only**; the
  proposer's own rights still decide every other target, checked again when it runs. `ask: "*"` lets anyone signed in
  propose it on that target. Organyzm's RACI: `space.add_parent: {by: participate, ask: "*", "on": parent}`: who works
  on an action (`link: contribute` of its kind) puts it under a space she does not work in; someone of that space
  accepts, and it runs with her authority on that space and the proposer's on the action.

## Levels of agreement (oz-confirmations)

A held call says what its decision needs (`held_calls.level`, `level` in `GET /approvals`):

| Level | Who decides, from where | Rules that give it |
|---|---|---|
| `device` (default) | the person, from her own device Stroma verified (rule R3: the server's word is never enough) | every rule without `confirm`; every action of the model's `device:` whatever its rule says; a proposal (`ask`); a device-only call asked with a session |
| `server` | the person, her session is enough: an application without a verified device (the API), or a linked channel answering for her (« oui », 👍 in Signal) | `approvals.<a>.confirm: server` (model, or a manifest's `approval`); what an agent asks outside its delegation when the action needs no device |

```yaml
approvals:
  notion.write: {by: self, when: agent, confirm: server}   # her agent writes in Notion: her session agrees
  role.*: {by: self, when: agent}                           # device: role.* is in device:, it stays there
```

This **adds** a level; it never lowers the device one: `DeviceGate` forces `device` on every wait of a device-only
action, a carried proof (a capability's token) never decides, an agent never decides. The core checks the level again
at each decision (`Pipeline::decide`): a `Proof::Server` decision on a `device` call is refused and recorded.

**Always allow here.** On a call of level `server` that waits for her alone (`by: self`, asked by her agent) on a
space, `approval.decide {call, decision: approve, always: true}` also records an agreement given for good
(`standing_approvals`: person × action × space): her agent then does that action on that space, and below it down to a
barrier (`inherit: false`), without asking (`StandingGate`, outermost, lets such a wait of level `server` through
whatever held it — the model's rule or a delegation's edge —; `Access::reach`). `GET
/approvals/always[?node=]` lists hers; `approval.forget {id}` takes one back (the question comes back). Never for the
`device` level, never for someone else's call.

**The node's own agent let into a person's own spaces.** `[approval] agent_enters = [kinds]` (with `agent_role`): a
`role.grant` that lets the node's own agent (`[agents] node_agent`) into a space of those kinds needs no device (the
agreement that made the space is enough); every other role still does.

## The setup's approval (stroma-17)

The setup of the organisation is the first held call of an instance. An owner answers the questionnaire in Impulse
([requests](requests.md#the-setup-a-questionnaire-in-impulse)); the last answer proposes `instance.setup`, held for
`by: owners` with the flow `stroma/default/setup` (`models/flows/setup.yaml`): every owner is asked in their Impulse
room, in plain sentences, with the poll **Approve / Reject** (the same poll as every request: `approve|<call>`,
`reject|<call>`); one of them decides (a person, from a device Stroma verified, as for any decision: the owner who
answered the questionnaire may approve it herself); reminded after 2 days, expired after 30; once settled, **every
owner** is told ("Approved by @lea…: the organisation "Acme Studio" is set up"). A second setup cannot be proposed
while one waits, nor once the organisation is set up.

## The core: held calls (stroma-actions)

The Gate answers `Allow | Deny(reason) | Hold(condition)`. On Hold, the pipeline records, in one transaction,
the journal entry (`action_calls.status = held`) and the held call (`held_calls`): who asked (with the device
proof), the input, the node, `by`, the deadline, the flow. States:

```
pending ──approve──▶ approved ──▶ running ──▶ done | failed
   ├──reject──▶ rejected        (journal: denied, "rejected by …")
   ├──deadline──▶ expired       (journal: denied, "expired …")
   └──flow──▶ cancelled         (journal: denied, "cancelled by flow:… ")
```

A **decision** is the action `approval.decide` (`{ call, decision: approve | reject, note? }`), through the same
write path, journaled like any call and device-only in `stroma/default` (`device: [member.vouch,
approval.decide]`). The core (`Pipeline::decide`) accepts it only when **all** hold, whoever calls:

1. the decider is a person, never an agent;
2. the decision comes from their device itself (never a proof carried by a capability's bounded token, D123),
   checked by rule R3, with an identity Stroma **verified**
   (`Proof::Device { identity: verified }`: emojis on the verification page or a vouch), never the server's
   word, never a `tofu` pin, unless the deployment says `[approval] identity = "tofu"` (oz-stroma-02, D42: for
   deployments without an operator to verify every person; the identity pinned on the person's first encrypted
   request then decides; a vouch, `member.vouch`, still needs a verified identity: a pin never turns into a
   verification by the back door);
3. the decider holds `by` on the node now (the model, through the `Access` port), or is the person of `by: self`;
4. the call is pending and its deadline has not passed (else it expires);
5. a flow never decides: `Decider::Flow` is always refused.

Every refused decision is recorded in the call's history (`held_log`: `refused`, by whom, why) and changes
nothing. The same decision twice answers as the first (idempotent); another decision on a settled call is refused.

**Execution after approval** (`Pipeline::resume`): the call is claimed (`approved` → `running`) under the row
lock, the request is checked again (catalog, schema, kinds, Authorizer: the requester must still be allowed to ask),
then run by its executor under its own call ID (journal `held` → `done`). It runs at most once: a second resume
answers the stored output, a call running elsewhere is not run again, and a `running` call left by a crash is
settled from the journal (done if the executor committed), never run twice. The runner resumes approved calls the
decision itself did not run.

Tables (`0012_held_calls.sql`): `held_calls`, `held_log` (history), `held_solicitations` (the messages that
asked someone; a reply to one of them is a decision on that call).

## Flows: the format (`schemas/flows/flow.v1.schema.json`)

Only what approval needs; stroma-flows will open it to developers.

```yaml
format: stroma.flow.v1
name: stroma/default/approval            # models/flows/approval.yaml
params: {remind_after: 48h, expire_after: 7d}
deadline: expire_after                   # the core's deadline of the held call
on:
  held:                                  # run in order once the call is held; a wait stops until its time
    - solicit: approvers                 # each holder of `by` (never an agent), in their Impulse room
    - wait: remind_after
    - remind: approvers
    - wait: deadline
    - expire                             # accepted by the core only once the deadline has passed
  settled:                               # once, when done, failed, rejected, expired or cancelled
    - notify: requester
  graph:                                 # a change of the graph on the call's space (an archive: also below)
    changes: [node.archived]
    steps: [{cancel: the space was archived}, {notify: requester}]
```

Steps: `solicit`, `remind`, `notify` (`approvers` or `requester`), `wait` (a duration `30s`, `15m`, `48h`,
`7d`, a parameter, or `deadline`), `expire`, `cancel`. Delays: the flow's `params`, overridden by the
daemon's `[approval.params]` (every flow), overridden by an approval rule's `params` (that action). The format has
**no step that decides**; a flow naming one (`decide`, `approve`, `reject`, outside the schema) is still loaded and
the runner hands it to the core, which refuses it and records the attempt: the guarantee is the core's, whatever
flow runs (the bench's `bench/config/flow-decides.yaml` checks it).

The approval flows are flows by default of Stroma (`stroma/default/approval`: deadlines and reminders;
`stroma/default/setup`), next to its flows of actions (reconciliation, news: [actions](actions.md#stroma-s-own-work-flows));
they cannot be stopped (a waiting call needs them). `flow.create` adds one (an owner, approved by an owner); the rules
that name it use it from the next start of the daemon.

The **runner** (`stroma_approval::Runner`, a worker of the daemon, every `[approval] tick_secs`) plays the flows:
the `held` steps of each pending call from where it stopped (`held_calls.flow_state`), the `graph` triggers
(outbox subscriber `approval`), the core's deadline whatever the flow (`expire_due`), approved calls not run yet,
and the `settled` steps once.

## From Element

Bob writes `archive dupont~k3x9a2` in his command center → *⏸ Archive a space needs an approval from Alice. You will
be told in Impulse.* Alice gets, in hers:

> 🔔 Bob asks: Archive a space in Dupont (node: Dupont). Answer the poll, or reply approve or reject to this message,
> from a device of yours that Stroma verified. Without a decision it expires on ….

Stroma's messages name the action by its label, spaces and people by their names (stroma-18); the call's ID and the
raw input stay in the event's metadata (below), never in the text.

The request comes in the approver's **Impulse** room (stroma-16), followed by a poll *(✅ Approve / ⛔ Reject)*. A
decision is, from any room of the person with Stroma's device:

- a **reply** to that message: `approve`, `yes`, `ok`, `oui`… or `reject`, `no`, `non`… (a note may follow);
- the **answer to its poll** (an encrypted poll response of their device, checked by rule R3 like a message);
- the same words followed by the call ID (`reject 0193… not this week`);
- a bare `yes` / `oui` when exactly one call waits for this person;
- a structured `EVENT_NS.approval.v1` `{ call_id, decision, note? }` (with a text body).

Never a reaction: reactions are not encrypted and the server could forge them. Bob is told the outcome in his
Impulse room; the decision's journal line goes to the space's room (*📒 ✅ Alice: Approve or reject, done*).
Stroma's messages about a held call carry `EVENT_NS.approval.v1` `{ v, kind: solicit | remind | notify, call_id,
action, requester, node, by, state, expires_at_ms }`.

## Preview

`POST /_stroma/v0/preview/{action}` (and `Pipeline::preview`) asks the Gate without effect: a call that would wait
answers `gate: { decision: "hold", reason, approver: "manage", approvers: ["@alice:…"] }`.

## Configuration

```toml
[approval]
flows = ["/etc/stroma/flows/two-owners.yaml"]   # besides stroma/default/approval
params = { remind_after = "48h", expire_after = "7d" }
tick_secs = 15
identity = "verified"                          # or "tofu": who decides needs only an identity pinned on first use
agent_enters = ["account", "signal"]           # the node's own agent enters these kinds without the person's device
agent_role = "agent"

[agents]
users = ["@tom-agent:acme.example"]   # a fallback since stroma-10: agents are @<prefix>agent_* or register themselves
```

**Agents acting for a person** (stroma-10, [`mcp.md`](mcp.md)): what an agent asks outside the delegations its person sent
waits for that person (`by: self`, the default flow), as `{when: agent, by: self}` does; the solicitation says *"your agent
@… asks …"*. Inside a delegation, the rules above apply (an agent always waits where one does).

## Federation and encryption (designed for, not tested)

Approvers are full Matrix IDs from any homeserver; their decisions are checked by rule R3 like any request (their
server can delay a decision, never forge one). Only the command centers and Impulse rooms are read; nothing depends on the rooms of spaces.
Witnesses (level 2) are left for later: the solicitation already goes to each approver's own room.
