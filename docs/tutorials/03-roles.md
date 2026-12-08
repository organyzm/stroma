# Tutorial 3: roles

Permissions come from the model ([authorization](../authz.md)). `stroma/default` has three roles, each including the
next: **owner** ⊃ **member** ⊃ **guest**; a role given on a space holds on every space below it. Lea is owner of Acme
since she created it. The variables (`$ACME`, `$REDESIGN`…) are those of [tutorial 2](02-organisation.md).

## 1. Give roles

```bash
as lea grant $REDESIGN @tom:acme.test member
as lea grant $HOMEPAGE @dupont:acme.test guest
```

Tom is now a member of Website redesign, Homepage and Write copy; Ms Dupont a guest of Homepage and Write copy. Stroma
invites them to the Matrix rooms of those spaces and removes them when they lose the role.

## 2. Ask why

```bash
as lea can @tom:acme.test contribute $COPY
```

```text
yes: member on Website redesign (2 levels above)
  path: write-the-copy~80xcmg < homepage~chb1h1 < website-redesign~hsrsar
```

```bash
as lea can @dupont:acme.test contribute $COPY      # exits 1
as lea can @tom:acme.test manage $COPY             # exits 1: manage is for owners
```

```text
no: @dupont:acme.test has guest on Homepage (1 level above); contribute needs member or owner
no: @tom:acme.test has member on Website redesign (2 levels above); manage needs owner
```

| Who, on Write copy | view | contribute | manage |
|---|---|---|---|
| Lea (owner of Acme) | ✅ | ✅ | ✅ |
| Tom (member of Website redesign) | ✅ | ✅ | ❌ |
| Ms Dupont (guest of Homepage) | ✅ | ❌ | ❌ |

## 3. What each one sees

```bash
as tom tree
as dupont tree
```

Both see the whole tree: Acme is `internal`, a space is as open as the most open of its ancestors, and any role in the
organisation (even Ms Dupont's guest role) makes a person a member of its root. Seeing is not acting: they still may
only do what their roles allow. To show each person only their own branch, make the root private:

```bash
as lea call space.set_visibility node=$ACME visibility=private
```

Rooms stay invite-only either way: Stroma invites to a space's room only the people with a role on it or above.

## 4. The rules no model changes

```bash
as tom grant $REDESIGN @dupont:acme.test owner       # refused: Tom does not hold owner, nor grant
as lea revoke $ACME @lea:acme.test                   # refused: a root always keeps an owner
```


```text
"code": "refused", "error": "refused: @tom:acme.test has member on Website redesign (here); grant needs owner (node: website-redesign~hsrsar)"
"code": "conflict", "error": "conflict: @lea:acme.test is the last owner of acme-studio~br37gp: every root keeps an owner (give the role to someone else first)"
```

Both exit 1 and are journaled. The other fixed rules: a delegation never exceeds the
delegator's rights, an agent never approves, every request is recorded ([security](../security.md)).

## 5. Letting people in

Granting is one way in. Three more, each in its own place of the model ([authorization](../authz.md)):

- **Invite by e-mail**: `as lea call member.invite node=$REDESIGN email=dupont@bakery.example role=guest` sends a
  one-time link through an e-mail capability, once `[invitations]` is set ([installation](../install.md)); the person
  who opens it, signed in, accepts with `member.accept`.
- **Join by oneself**: a model with `joins: {guest: {mode: open, visibility: public}}` lets anyone who sees a space
  take `guest` there with `member.join`; `mode: request` makes it a proposal an owner approves.
- **Propose what one may not do**: `approvals: {role.grant: {by: grant, ask: contribute}}` lets Tom propose a role;
  it waits for someone who holds `grant` and runs with their authority ([approval](../approval.md)).

A role of `scope: here` holds on its space only, and a kind with `members: here` invites to its room only the people
given a role there (the others enter on demand with `space.join`).

## 6. The journal

```bash
as tom calls --limit 5
```

Each call, done or refused, with its reason: here Tom's refused `role.grant`, `"via": "server"` (the homeserver vouched
for him; a request from his device says `device`). Next: [a capability in TypeScript](04-capability-typescript.md).
