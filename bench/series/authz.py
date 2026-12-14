#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""AUTHZ and ROOMS series of the Stroma test bench (stroma-04-authz). Runs on the server, as root, through
bench/run.sh --series authz (which holds the bench lock). Standard library only; helpers shared with graph.py.

AUTHZ (the model stroma/default, roles in Postgres, decisions by OpenFGA over flattened ancestors):
  Z1  Bob, member of the team Web, contributes in Maquettes three levels below (with the path as the reason)
  Z2  Carla, guest of Web, sees Maquettes but may not contribute: refused, with the reason
  Z3  the only owner of a root cannot be removed (not even by herself); a member may not remove her
  Z4  giving roles is for owners (a member is refused; the rule "only a role one holds" is in the unit tests)
  Z5  reading the tree is filtered by view: Dan sees nothing of the run, Bob sees Web and below, not Acme
  Z6  every refusal is journaled
  Z7  rebuild and comparison (stroma authz compare in the daemon's container): 0 differences
  Z8  the grouped check (POST /can, D121): Bob's answers in one request, in order, as GET /can gives them one by one;
      a space he does not see answers not_found; a check for someone else and more than 100 checks refused (400);
      five grouped requests at once all answered (no 503)
BARRIER (stroma-19: a kind of `inherit: false` stops what is held above it; the bench's kinds myspace and private):
  H1  permitted: Alice, member of Carla's organisation, creates her own space under it (she owns it) and writes there
  H2  refused: Carla, owner of the organisation, opens Alice's space (404), archives it or takes a role there (403,
      the reason says barrier)
  H3  permitted: Bob, given member by Alice in a private space under her space, writes there; he sees neither her
      space nor the organisation
  H4  rooms: Carla is not invited to the room of Alice's space nor moderates it; Alice is invited
  H5  one own space per person under an organisation: Alice's second one refused
  H6  Alice leaves the organisation (member.remove by Carla): she keeps nothing, her own space included; Bob keeps
      the private space; Carla still sees nothing of it
ROOMS (membership of the rooms @stroma created, from roles; rooms stay invite):
  M1  Bob receives member on Web: invited to the rooms of Web and of Dupont below, not to Acme's
  M2  an owner moderates (level 50), a member does not
  M3  Dupont moves under Ops (Bob has no role there): same room ID, Bob removed from it, still in Web
  M4  Bob's role removed: removed from Web's room
  M5  Dan, never given a role, is never invited by @stroma
  M6  correction after the fact: Alice (moderator) invites Dan by hand; @stroma removes him (no role)

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/authz-last.json.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402  (Person, create, room_of, accept, enc)

RUN = b.RUN_ID
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:300]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if not ok else ""),
          flush=True)
    return ok


def can(person, user, permission, node):
    s, body = person.api("GET", "/can?user=%s&permission=%s&node=%s" % (g.enc(user), permission, g.enc(node)))
    return body if s == 200 else {"status": s, "body": body}


def membership(person, room, user):
    return (person.state(room, "m.room.member", user) or {}).get("membership")


def tree_ids(person):
    s, body = person.api("GET", "/tree?limit=2000")
    return {n["id"] for n in body.get("nodes", [])} if s == 200 else None


def stroma_invites(room, user):
    return int(b.sql("SELECT count(*) FROM appservice_event WHERE room_id = %s AND event_type = 'm.room.member' "
                     "AND state_key = %s AND event->>'sender' = %s AND event->'content'->>'membership' = 'invite'"
                     % (b.q(room), b.q(user), b.q(b.STROMA))) or 0)


def compare():
    """stroma authz compare in the daemon's container (waits until the tuples writer caught up)."""
    out = None
    for _ in range(10):
        try:
            p = b.dc("exec", "-T", "stroma", "stroma", "authz", "compare", "--config", "/config/stroma.toml")
            out = json.loads(p.stdout)
        except Exception as err:  # noqa: BLE001  (exit 1 when something differs)
            text = getattr(err, "stdout", "") or ""
            try:
                out = json.loads(text)
            except ValueError:
                out = {"error": str(err)[:200], "stderr": (getattr(err, "stderr", "") or "")[:300]}
        if not out.get("lagging") and "error" not in out:
            return out
        time.sleep(3)
    return out


def barrier(alice, bob, carla, roots, rooms):
    """H1-H6: a person's own space and a private space under an organisation (inherit: false)."""
    org = g.create(carla, "Barrier org %s" % RUN, "organization")
    roots.append((carla, org))
    s0, _ = carla.call("role.grant", {"node": org, "user": alice.id, "role": "member"})
    # H1: Alice's own space, and a task in it.
    s, out = alice.call("space.create", {"name": "Alice's space %s" % RUN, "kind": "myspace", "parent": org})
    mine = out.get("node") if s == 200 else None
    s2, task = alice.call("space.create", {"name": "Alice's notes %s" % RUN, "kind": "task", "parent": mine}) \
        if mine else (0, {})
    why = can(alice, alice.id, "manage", mine) if mine else {}
    check("H1", "permitted: Alice creates her own space under Carla's organisation, owns it and writes there",
          s0 == 200 and s == 200 and s2 == 200 and why.get("allowed") is True and "owner on Alice" in why.get("reason", ""),
          (s0, s, out, s2, task, why))
    if not mine:
        return
    # H2: Carla, owner of the organisation.
    s_open, _ = carla.api("GET", "/nodes/" + mine)
    s_arch, arch = carla.call("space.archive", {"node": mine})
    s_take, take = carla.call("role.grant", {"node": mine, "user": carla.id, "role": "owner"})
    check("H2", "refused: Carla, owner of the organisation, opens Alice's space (404), archives it or takes a role there "
          "(403, the reason says barrier)",
          s_open == 404 and s_arch == 403 and "barrier" in arch.get("error", "") and s_take == 403
          and "barrier" in take.get("error", ""), (s_open, s_arch, arch, s_take, take))
    # H3: a private space between Alice and Bob.
    duo = g.create(alice, "Duo %s" % RUN, "private", mine)
    s, out = alice.call("role.grant", {"node": duo, "user": bob.id, "role": "member"})
    s2, task = bob.call("space.create", {"name": "Bob's draft %s" % RUN, "kind": "task", "parent": duo})
    v_mine, v_org = can(bob, bob.id, "view", mine), can(bob, bob.id, "view", org)
    check("H3", "permitted: Bob, member of a private space under Alice's, writes there; sees neither her space nor the "
          "organisation", s == 200 and s2 == 200 and v_mine.get("allowed") is not True and v_org.get("allowed") is not True,
          (s, out, s2, task, v_mine, v_org))
    # H4: the room of Alice's space.
    room = g.room_of(alice, mine)
    if room:
        rooms.append(room)
    # Alice is not in the room yet (she cannot read it): @stroma's invitation, then she joins and reads it.
    alice_in = b.wait_for(lambda: stroma_invites(room, alice.id) > 0, 60, 1) if room else False
    if alice_in:
        g.accept(alice, room)
    users = ((alice.state(room, "m.room.power_levels") or {}).get("users", {})) if alice_in else {}
    check("H4", "rooms: Carla is not invited to the room of Alice's space nor moderates it; Alice is invited",
          room and alice_in and membership(alice, room, carla.id) is None and carla.id not in users
          and users.get(alice.id) == 50 and stroma_invites(room, carla.id) == 0,
          (room, alice_in, membership(alice, room, carla.id) if room else None, users))
    # H5: one per person.
    s, out = alice.call("space.create", {"name": "Another %s" % RUN, "kind": "myspace", "parent": org})
    check("H5", "one own space per person under an organisation: Alice's second one refused",
          s == 403 and "one per person" in out.get("error", ""), (s, out))
    # H6: Alice leaves the organisation.
    s, resp = carla.call("member.remove", {"node": org, "user": alice.id})
    out = resp.get("output", {}) if isinstance(resp, dict) else {}
    gone = b.wait_for(lambda: can(alice, alice.id, "view", mine).get("allowed") is not True, 30, 1)
    v_duo = can(alice, alice.id, "view", duo)
    b_duo = can(bob, bob.id, "contribute", duo)
    s_open, _ = carla.api("GET", "/nodes/" + mine)
    check("H6", "Alice leaves the organisation (member.remove): she keeps nothing, her own space included; Bob keeps "
          "the private space; Carla still sees nothing of it",
          s == 200 and len(out.get("removed", [])) == 3 and gone and v_duo.get("allowed") is not True
          and b_duo.get("allowed") is True and s_open == 404,
          (s, len(out.get("removed", [])), gone, v_duo.get("allowed"), b_duo.get("allowed"), s_open))


def main():
    alice, bob, carla, dan = g.Person("alice"), g.Person("bob"), g.Person("carla"), g.Person("dan")
    people = [alice, bob, carla, dan]
    roots, rooms = [], []
    try:
        check("Z0", "Alice, Bob, Carla and Dan sign in to Stroma with an OpenID token",
              all(p.session for p in people), [p.user for p in people if not p.session])
        acme = g.create(alice, "Acme authz %s" % RUN, "organization")
        roots.append(acme)
        web = g.create(alice, "Web %s" % RUN, "team", acme)
        ops = g.create(alice, "Ops %s" % RUN, "team", acme)
        clients = g.create(alice, "Clients %s" % RUN, "folder", web)
        dupont = g.create(alice, "Dupont %s" % RUN, "project", clients)
        maquettes = g.create(alice, "Maquettes %s" % RUN, "deliverable", dupont)
        acme_room, web_room, dupont_room = (g.room_of(alice, n) for n in (acme, web, dupont))
        rooms += [r for r in (acme_room, web_room, dupont_room) if r]
        for r in (acme_room, web_room, dupont_room):
            g.accept(alice, r)

        # Z1 / M1: Bob, member of the team.
        s, out = alice.call("role.grant", {"node": web, "user": bob.id, "role": "member"})
        why = can(bob, bob.id, "contribute", maquettes)
        s2, task = bob.call("space.create", {"name": "Bob's task %s" % RUN, "kind": "task", "parent": maquettes})
        check("Z1", "Bob, member of Web, contributes in Maquettes three levels below (reason: the role and where)",
              s == 200 and why.get("allowed") is True and "member on Web" in why.get("reason", "")
              and "3 levels above" in why.get("reason", "") and s2 == 200, (s, out, why, s2, task))
        invited = b.wait_for(lambda: membership(alice, web_room, bob.id) == "invite"
                             and membership(alice, dupont_room, bob.id) == "invite", 60, 1)
        check("M1", "Bob is invited by @stroma to the rooms of Web and Dupont (below), not to Acme's",
              invited and membership(alice, acme_room, bob.id) is None,
              (membership(alice, web_room, bob.id), membership(alice, dupont_room, bob.id),
               membership(alice, acme_room, bob.id)))
        for r in (web_room, dupont_room):
            g.accept(bob, r)
        rooms.append(web_room)

        # Z2: Carla, guest.
        alice.call("role.grant", {"node": web, "user": carla.id, "role": "guest"})
        s, out = carla.call("space.create", {"name": "Carla's %s" % RUN, "kind": "task", "parent": maquettes})
        seen = g.node(carla, maquettes).get("id") == maquettes
        msg = out.get("error", "")
        check("Z2", "Carla, guest of Web, sees Maquettes but may not contribute: refused, with the reason",
              seen and s == 403 and out.get("code") == "refused" and "guest on Web" in msg and "needs member" in msg,
              (seen, s, out))

        # Z8: the grouped check (D121).
        asked = [("contribute", maquettes), ("manage", maquettes), ("view", acme), ("view", web), ("contribute", maquettes)]
        s, grouped = bob.api("POST", "/can", {"checks": [{"permission": p, "node": n} for p, n in asked]})
        res = grouped.get("results", []) if s == 200 else []
        one = [can(bob, bob.id, p, n) for p, n in asked]
        same = len(res) == len(asked) and all(
            r_.get("code") == "not_found" if "status" in o
            else o.get("allowed") is r_.get("allowed") and o.get("reason") == r_.get("reason")
            for o, r_ in zip(one, res))
        s_other, other = bob.api("POST", "/can", {"checks": [{"permission": "manage", "node": web, "user": alice.id}]})
        s_many, many = bob.api("POST", "/can", {"checks": [{"permission": "view", "node": web}] * 101})
        import threading
        burst = []

        def ask():
            burst.append(bob.api("POST", "/can", {"checks": [{"permission": p, "node": n} for p, n in asked] * 4})[0])
        ts = [threading.Thread(target=ask) for _ in range(5)]
        for t in ts:
            t.start()
        for t in ts:
            t.join()
        check("Z8", "the grouped check (POST /can): Bob's answers in order, as GET /can gives them; Acme (hidden from "
              "him) not_found; for someone else and 101 checks refused (400); five at once all answered",
              s == 200 and grouped.get("user") == bob.id and same and [x.get("allowed") for x in res] ==
              [True, False, False, True, True] and res[2].get("code") == "not_found" and s_other == 400
              and s_many == 400 and burst == [200] * 5,
              {"s": s, "same": same, "allowed": [x.get("allowed") for x in res], "codes": [x.get("code") for x in res],
               "one": [o.get("allowed", o.get("status")) for o in one], "other": s_other, "many": s_many, "burst": burst})

        # Z3: the only owner of a root.
        s, out = alice.call("role.revoke", {"node": acme, "user": alice.id})
        s2, out2 = bob.call("role.revoke", {"node": acme, "user": alice.id})
        check("Z3", "the only owner of a root cannot be removed (409, even by herself); a member may not try (403)",
              s == 409 and "last owner" in out.get("error", "") and s2 == 403, (s, out, s2, out2))

        # Z4: no granting a role one does not hold.
        s, out = bob.call("role.grant", {"node": web, "user": dan.id, "role": "owner"})
        check("Z4", "Bob (member) may not give roles: in stroma/default, grant needs owner",
              s == 403 and "grant needs owner" in out.get("error", ""), (s, out))

        # Z5: the tree, filtered by view.
        d_ids, b_ids = tree_ids(dan), tree_ids(bob)
        mine = {acme, web, ops, clients, dupont, maquettes}
        s_dan, _ = dan.api("GET", "/nodes/" + web)
        check("Z5", "the tree is filtered by view: Dan sees none of the run's spaces (404 on Web); Bob sees Web and "
              "below, not Acme nor Ops",
              d_ids is not None and not (d_ids & mine) and s_dan == 404 and b_ids is not None
              and {web, clients, dupont, maquettes} <= b_ids and acme not in b_ids and ops not in b_ids,
              (sorted(d_ids & mine) if d_ids else d_ids, s_dan, sorted(mine - (b_ids or set()))))

        # M2: moderators.
        pl = alice.state(web_room, "m.room.power_levels") or {}
        users = pl.get("users", {})
        check("M2", "in Web's room, Alice (owner) moderates at 50, Bob (member) is not listed",
              users.get(alice.id) == 50 and bob.id not in users, users)

        # M3: a move keeps the room, Bob leaves the moved room only.
        s, out = alice.call("space.move", {"node": dupont, "to": ops})
        same = g.node(alice, dupont).get("room_id") == dupont_room
        removed = b.wait_for(lambda: membership(alice, dupont_room, bob.id) == "leave", 60, 1)
        check("M3", "Dupont moved under Ops (no role for Bob there): same room ID, Bob removed from it, still in Web",
              s == 200 and same and removed and membership(alice, web_room, bob.id) == "join",
              (s, out, same, membership(alice, dupont_room, bob.id), membership(alice, web_room, bob.id)))

        # M4: role removed.
        s, out = alice.call("role.revoke", {"node": web, "user": bob.id})
        gone = b.wait_for(lambda: membership(alice, web_room, bob.id) == "leave", 60, 1)
        check("M4", "Bob's role removed: @stroma removes him from Web's room", s == 200 and gone,
              (s, out, membership(alice, web_room, bob.id)))

        # M5: Dan never invited by @stroma.
        check("M5", "Dan, never given a role, was never invited by @stroma to the run's rooms",
              all(stroma_invites(r, dan.id) == 0 for r in (acme_room, web_room, dupont_room)),
              [stroma_invites(r, dan.id) for r in (acme_room, web_room, dupont_room)])

        # M6: correction after the fact.
        st, _ = alice.mx("POST", "/rooms/%s/invite" % g.enc(web_room), {"user_id": dan.id})
        undone = b.wait_for(lambda: membership(alice, web_room, dan.id) == "leave", 60, 1)
        reason = (alice.state(web_room, "m.room.member", dan.id) or {}).get("reason", "")
        check("M6", "Alice (moderator) invites Dan by hand: @stroma withdraws it (no role), with the reason",
              st == 200 and undone and "no role" in reason, (st, membership(alice, web_room, dan.id), reason))

        barrier(alice, bob, carla, roots, rooms)

        # Z6: refusals journaled.
        n = int(b.sql("SELECT count(*) FROM action_calls WHERE status = 'refused' AND actor IN (%s, %s) "
                      "AND created_at > now() - interval '30 minutes'" % (b.q(bob.id), b.q(carla.id))) or 0)
        n_fail = int(b.sql("SELECT count(*) FROM action_calls WHERE status = 'failed' AND actor = %s "
                           "AND action = 'role.revoke' AND created_at > now() - interval '30 minutes'"
                           % b.q(alice.id)) or 0)
        check("Z6", "every refusal is journaled (Carla's, Bob's; Alice's last-owner attempt as failed)",
              n >= 3 and n_fail >= 1, (n, n_fail))

        # Z7: rebuild and comparison.
        rep = compare()
        check("Z7", "stroma authz compare: every tuple rebuilt from Postgres, 0 differences with OpenFGA",
              rep.get("missing") == 0 and rep.get("extra") == 0 and rep.get("expected", 0) > 0, rep)
    finally:
        alice.sign_in_stroma()
        for r in roots:
            if isinstance(r, tuple):
                r[0].sign_in_stroma()
                r[0].call("space.archive", {"node": r[1]})
            else:
                alice.call("space.archive", {"node": r})
        for p in people:
            for r in set(rooms):
                if membership(alice, r, p.id) in ("join", "invite"):
                    p.mx("POST", "/rooms/%s/leave" % g.enc(r), {})
            p.logout()

    passed = sum(1 for r in results if r["ok"])
    summary = {"series": "AUTHZ+ROOMS", "run": RUN, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
               "passed": passed, "total": len(results), "results": results}
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "authz-last.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("RESUME AUTHZ+ROOMS: %d/%d ok (run %s)" % (passed, len(results), RUN))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
