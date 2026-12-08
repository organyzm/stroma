#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""SOCLE series of the Stroma test bench (oz-stroma-02): the generic rules an organisation like Organyzm needs, with
the bench model (bench/config/model.yaml: a role `crew` of scope here that may propose roles, entries, the kinds
circle and lobby). Runs on the server, as root, through bench/run.sh --series socle (which holds the bench lock).
The encrypted part (Alice's device) is the client of the REQUESTS series in mode `socle`.

  S0  Alice, Bob, Carla and Dan sign in to Stroma
  S1  scope here: Bob, crew of Web, creates in Web; in Dupont (below Web) he is refused, the reason says his role holds
      on Web only
  S2  members here: in Circle (kind circle), Bob (crew there) is invited; Carla (member of Acme, above) is not, though
      she is invited to Web (kind team, inherited); Alice (owner of Acme) is not invited either
  S3  levels follow the model (D69): in Circle's room Alice (owner, above, not invited) is at 50, Bob is not listed
  S4  space.join: Carla enters Circle on demand (invited by Stroma); Dan (no role) is refused
  S5  a kind's own permission to be created: Carla (member of Acme) may not create a circle (manage needed)
  S6  kinds that stay put: a second lobby refused (unique_kind), the lobby neither archived nor moved (kind_fixed)
  S7  visibility from Alice's verified device: Web becomes internal (device-only action in the bench model)
  S8  ask lower than run: Bob (crew of Circle) proposes Dan as crew there: held, waiting for grant (202); Bob proposing
      Dan as owner is refused (nobody grants a role they do not hold); Carla (no propose) is refused
  S9  entries: Dan (a member of Acme by his role in Ops) takes guest on Web at once; asks crew on Web (held); a private
      space has no entry for him (refused)
  S10 Alice approves both from her verified device: Dan is crew of Circle and of Web, with Alice's authority recorded
  S11 Dan, crew of Circle now (a role given there), is invited to Circle's room
  S12 stroma authz compare: 0 differences with OpenFGA (scope here compiled without "from ancestor")
  S13 refusals journaled

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/socle-last.json.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
import requests as rq  # noqa: E402  (the encrypted client)
import authz as az  # noqa: E402  (can, membership, compare)

RUN = b.RUN_ID
results = rq.results
check = rq.check


def held_state(call_id):
    return b.sql("SELECT state FROM held_calls WHERE call_id = %s" % b.q(call_id or "-"))


def membership(person, room, user):
    return az.membership(person, room, user)


def main():
    alice, bob, carla, dan = g.Person("alice"), g.Person("bob"), g.Person("carla"), g.Person("dan")
    people = [alice, bob, carla, dan]
    roots, rooms = [], []
    try:
        check("S0", "Alice, Bob, Carla and Dan sign in to Stroma with an OpenID token",
              all(p.session for p in people), [p.user for p in people if not p.session])
        acme = g.create(alice, "Acme socle %s" % RUN, "organization")
        roots.append(acme)
        web = g.create(alice, "Web %s" % RUN, "team", acme)
        ops = g.create(alice, "Ops %s" % RUN, "team", acme)
        clients = g.create(alice, "Clients %s" % RUN, "folder", web)
        dupont = g.create(alice, "Dupont %s" % RUN, "project", clients)
        circle = g.create(alice, "Circle %s" % RUN, "circle", acme)
        web_room, circle_room = g.room_of(alice, web), g.room_of(alice, circle)
        rooms += [r for r in (web_room, circle_room) if r]

        # S1: scope here.
        alice.call("role.grant", {"node": web, "user": bob.id, "role": "crew"})
        s1, _ = bob.call("space.create", {"name": "Bob in Web %s" % RUN, "kind": "task", "parent": web})
        s2, out2 = bob.call("space.create", {"name": "Bob in Dupont %s" % RUN, "kind": "task", "parent": dupont})
        why = az.can(bob, bob.id, "contribute", dupont)
        # Bob does not see Dupont (his role holds on Web only): the API answers 404 rather than a reason.
        check("S1", "scope here: Bob, crew of Web, creates in Web; refused in Dupont below it, the reason says his role "
              "holds on Web only; Dupont is not even visible to him",
              s1 == 200 and s2 == 403 and "holds there only" in out2.get("error", "")
              and (why.get("allowed") is False or why.get("status") == 404),
              (s1, s2, out2, why))

        # S2-S3: members here, levels.
        alice.call("role.grant", {"node": circle, "user": bob.id, "role": "crew"})
        alice.call("role.grant", {"node": acme, "user": carla.id, "role": "member"})
        # Invitations sent by Stroma, as Stroma's journal of events has them (an invited person cannot read the
        # room's state yet).
        bob_in = b.wait_for(lambda: az.stroma_invites(circle_room, bob.id) > 0, 60, 1)
        carla_web = b.wait_for(lambda: az.stroma_invites(web_room, carla.id) > 0, 60, 1)
        time.sleep(3)
        carla_circle = az.stroma_invites(circle_room, carla.id) or None
        alice_circle = az.stroma_invites(circle_room, alice.id) or None
        g.accept(bob, circle_room)
        check("S2", "members here: Bob (crew of Circle) invited to Circle's room; Carla (member of Acme) not, though "
              "invited to Web's (team); Alice (owner above) not invited either",
              bob_in and carla_web and carla_circle is None and alice_circle is None,
              (bob_in, carla_web, carla_circle, alice_circle))
        pl = bob.state(circle_room, "m.room.power_levels") or {}
        users = pl.get("users", {})
        check("S3", "levels follow the model (D69): in Circle's room Alice (owner, above, not invited) is at 50, Bob "
              "(crew) is not listed", users.get(alice.id) == 50 and bob.id not in users, users)

        # S4: space.join.
        s, out = carla.call("space.join", {"node": circle})
        entered = b.wait_for(lambda: membership(bob, circle_room, carla.id) == "invite", 60, 1)
        sd, outd = dan.call("space.join", {"node": circle})
        check("S4", "space.join: Carla (member of Acme) enters Circle on demand, invited by Stroma; Dan (no role) is "
              "refused (403)",
              s == 200 and out.get("output", out).get("invited", True) and entered and sd == 403,
              (s, out, entered, sd, outd))
        g.accept(carla, circle_room)
        rooms.append(circle_room)

        # S5: a kind's own permission to be created.
        s, out = carla.call("space.create", {"name": "Carla's circle %s" % RUN, "kind": "circle", "parent": acme})
        check("S5", "Carla (member of Acme, contributes there) may not create a circle: the kind asks manage",
              s == 403 and "manage needs" in out.get("error", ""), (s, out))

        # S6: kinds that stay put.
        lobby = g.create(alice, "Lobby %s" % RUN, "lobby", acme)
        s1, o1 = alice.call("space.create", {"name": "Lobby 2 %s" % RUN, "kind": "lobby", "parent": acme})
        s2, o2 = alice.call("space.archive", {"node": lobby})
        s3, o3 = alice.call("space.move", {"node": lobby, "to": ops})
        check("S6", "kinds that stay put: a second lobby refused (unique_kind), the lobby neither archived nor moved "
              "(kind_fixed)",
              s1 == 409 and o1.get("code") == "unique_kind" and s2 == 409 and o2.get("code") == "kind_fixed"
              and s3 == 409 and o3.get("code") == "kind_fixed", (s1, o1, s2, o2, s3, o3))

        # Dan becomes a member of Acme's tree (guest of Ops): internal spaces open to him.
        alice.call("role.grant", {"node": ops, "user": dan.id, "role": "guest"})

        # S7-S10: Alice's device.
        _, room_a, _ = rq.secure_room(alice)
        if room_a:
            g.accept(alice, room_a)
        rq.node_client()
        calls = {}

        def on_phase(name, data):
            if name != "visible":
                return {}
            vis = (data.get("visibility") or {})
            check("S7", "Alice opens Web to the members of Acme from her verified device (space.set_visibility, "
                  "device-only): done", vis.get("status") == "done", vis)
            s, out = bob.call("role.grant", {"node": circle, "user": dan.id, "role": "crew"})
            calls["propose"] = out.get("call_id")
            s2, out2 = bob.call("role.grant", {"node": circle, "user": dan.id, "role": "owner"})
            s3, out3 = carla.call("role.grant", {"node": web, "user": dan.id, "role": "guest"})
            check("S8", "ask lower than run: Bob (crew of Circle) proposes Dan as crew: held for grant (202); as owner: "
                  "refused; Carla (no propose) refused",
                  s == 202 and calls["propose"] and held_state(calls["propose"]) == "pending" and s2 == 403
                  and "nobody grants" in out2.get("error", "") and s3 == 403,
                  (s, out, s2, out2, s3, out3))
            j1, o1 = dan.call("member.join", {"node": web, "role": "guest"})
            j2, o2 = dan.call("member.join", {"node": web, "role": "crew"})
            calls["entry"] = o2.get("call_id")
            j3, o3 = dan.call("member.join", {"node": lobby, "role": "guest"})
            guest = az.can(dan, dan.id, "view", web)
            check("S9", "entries: Dan takes guest on Web (internal) at once; asks crew there (held); refused on a "
                  "private space",
                  j1 == 200 and guest.get("allowed") is True and j2 == 202 and calls["entry"] and j3 == 403,
                  (j1, o1, j2, o2, j3, o3, guest))
            return {"calls": [c for c in (calls.get("propose"), calls.get("entry")) if c]}

        plan = {"mode": "socle", "ns": g.NS, "rooms": {"alice": room_a}, "root": acme, "internal": web}
        facts = rq.run_client(plan, users=("alice",), on_phase=on_phase)
        approved = facts.get("approved") or {}
        p, e = approved.get(calls.get("propose"), {}), approved.get(calls.get("entry"), {})
        crew_circle = az.can(dan, dan.id, "contribute", circle)
        crew_web = az.can(dan, dan.id, "contribute", web)
        authority = b.sql("SELECT string_agg(output->>'authority', ',' ORDER BY call_id) FROM held_calls "
                          "WHERE call_id IN (%s, %s)" % (b.q(calls.get("propose") or "-"), b.q(calls.get("entry") or "-")))
        check("S10", "Alice approves both from her verified device: Dan is crew of Circle and of Web, run with Alice's "
              "authority (recorded)",
              p.get("status") == "done" and e.get("status") == "done" and crew_circle.get("allowed") is True
              and crew_web.get("allowed") is True and authority == "%s,%s" % (alice.id, alice.id),
              (p, e, crew_circle, crew_web, authority))

        # S11: Dan, crew of Circle, invited there.
        dan_in = b.wait_for(lambda: membership(bob, circle_room, dan.id) == "invite", 60, 1)
        check("S11", "Dan, crew of Circle now (a role given there), is invited to Circle's room",
              dan_in, membership(bob, circle_room, dan.id))
        rooms.append(circle_room)

        # S12: comparison.
        rep = az.compare()
        check("S12", "stroma authz compare: every tuple rebuilt from Postgres, 0 differences with OpenFGA",
              rep.get("missing") == 0 and rep.get("extra") == 0 and rep.get("expected", 0) > 0, rep)

        # S13: refusals journaled.
        n = int(b.sql("SELECT count(*) FROM action_calls WHERE status = 'refused' AND actor IN (%s, %s, %s) "
                      "AND created_at > now() - interval '30 minutes'" % (b.q(bob.id), b.q(carla.id), b.q(dan.id)))
                or 0)
        check("S13", "every refusal is journaled (Bob's, Carla's, Dan's)", n >= 6, n)
    except Exception as err:  # noqa: BLE001
        check("S99", "the series ran to the end", False, repr(err))
    finally:
        alice.sign_in_stroma()
        for r in roots:
            alice.call("space.archive", {"node": r})
        for p in people:
            for r in set(rooms):
                if membership(bob, r, p.id) in ("join", "invite"):
                    p.mx("POST", "/rooms/%s/leave" % g.enc(r), {})
            p.logout()

    passed = sum(1 for r in results if r["ok"])
    summary = {"series": "SOCLE", "run": RUN, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
               "passed": passed, "total": len(results), "results": results}
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "socle-last.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("RESUME SOCLE: %d/%d ok (run %s)" % (passed, len(results), RUN))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
