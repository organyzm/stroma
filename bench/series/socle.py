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
  oz-stroma-02b:
  S14 capabilities of a kind: Circle got echo when created, a project when it became a circle (journaled by_kind);
      a team (none listed) has none
  S15 share: false: Alice works in her personal space; a role for Bob, opening it, inviting someone there: refused
  S16 redact by kind: 50 in a circle's room (its moderators redact), 100 in a team's
  S17 space.describe: Alice describes Circle (kept, shown as the room's topic); Bob (no manage) refused
  S18 a capability's second target: echo.move from Circle to Web, Alice permitted; Bob (no manage on Web) refused
  S19 a private output: echo.peek answers Alice; the journal keeps {private: true} only
  S20 member.invite: Alice invites Dan's address as crew of Circle B (mail.send, Mailpit); Bob (no grant) refused
  S21 member.accept: Dan with another address's link refused; with his own, crew of Circle B and invited; again refused
  S22 member.invite_revoke: the withdrawn link refused; no token in the journal

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/socle-last.json.
"""
import json
import os
import re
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

        # oz-stroma-02b: S14-S22.
        def key(node):
            return (node or "-").split("~")[-1]

        def installed(node, cap):
            return int(b.sql("SELECT count(*) FROM capability_installs WHERE node = %s AND capability = %s AND enabled"
                             % (b.q(key(node)), b.q(cap))) or 0)

        # S14: capabilities of a kind, at creation and at a change of kind.
        later = g.create(alice, "Later %s" % RUN, "project", acme)
        sk, ok_ = alice.call("space.set_kind", {"node": later, "kind": "circle"})
        circle_echo = b.wait_for(lambda: installed(circle, "echo") == 1, 30, 1)
        later_echo = b.wait_for(lambda: installed(later, "echo") == 1, 30, 1)
        by_kind = b.sql("SELECT count(*) FROM action_calls WHERE action IN ('action.enable', 'capability.enable') "
                        "AND output->>'by_kind' = "
                        "'circle' AND input->>'node' IN (%s, %s)" % (b.q(key(circle)), b.q(key(later))))
        check("S14", "capabilities of a kind: Circle got echo at its creation, Later when it became a circle (journaled "
              "by_kind); Web (team, none listed) has none",
              circle_echo and sk == 200 and later_echo and by_kind == "2" and installed(web, "echo") == 0,
              (circle_echo, sk, ok_, later_echo, by_kind, installed(web, "echo")))

        # S15: share: false.
        mine = g.create(alice, "Mine %s" % RUN, "personal")
        roots.append(mine)
        t1, _ = alice.call("space.create", {"name": "Note %s" % RUN, "kind": "task", "parent": mine})
        r1, o1 = alice.call("role.grant", {"node": mine, "user": bob.id, "role": "guest"})
        r2, o2 = alice.call("space.set_visibility", {"node": mine, "visibility": "internal"})
        r3, o3 = alice.call("member.invite", {"node": mine, "email": "bob-%s@example.com" % RUN, "role": "guest"})
        check("S15", "share: false: Alice works in her personal space; giving Bob a role there, opening it, inviting "
              "someone: refused (403, share: false)",
              t1 == 200 and all(s == 403 and "share: false" in o.get("error", "") for s, o in ((r1, o1), (r2, o2), (r3, o3))),
              (t1, r1, o1, r2, o2, r3, o3))

        # S16: the redact level of a kind.
        g.accept(alice, web_room)
        rooms.append(web_room)
        pl_c = bob.state(circle_room, "m.room.power_levels") or {}
        pl_w = alice.state(web_room, "m.room.power_levels") or {}
        check("S16", "redact by kind: in Circle's room (circle: redact 50) moderators may redact; Web's (team) keeps 100",
              pl_c.get("redact") == 50 and pl_w.get("redact") == 100, (pl_c.get("redact"), pl_w.get("redact")))

        # S17: space.describe.
        text = "What the circle of %s is about" % RUN
        d1, od1 = alice.call("space.describe", {"node": circle, "description": text})
        d2, od2 = bob.call("space.describe", {"node": circle, "description": "Bob's"})
        topic = b.wait_for(lambda: (bob.state(circle_room, "m.room.topic") or {}).get("topic") == text, 60, 1)
        stored = b.sql("SELECT description FROM nodes WHERE key = %s" % b.q(key(circle)))
        check("S17", "space.describe: Alice describes Circle, kept by Stroma and shown as its room's topic; Bob (crew, "
              "no manage) refused", d1 == 200 and stored == text and topic and d2 == 403, (d1, od1, stored, topic, d2, od2))

        # S18-S19: a capability's second target and private output (echo, enabled on Circle by its kind).
        for p in (alice, bob):
            p.call("account.connect", {"capability": "echo", "account": {"access_token": "bench-%s" % RUN}})
        m1, om1 = alice.call("echo.move", {"node": circle, "to": web})
        m2, om2 = bob.call("echo.move", {"node": circle, "to": web})
        check("S18", "second target: Alice's echo.move from Circle to Web reaches echo with both spaces; Bob (crew of Web, "
              "no manage there) refused on the target to (403)",
              m1 == 200 and (om1.get("output", {}).get("to") or {}).get("key") == key(web)
              and m2 == 403 and "(to:" in om2.get("error", ""), (m1, om1, m2, om2))
        k1, ok1 = alice.call("echo.peek", {"node": circle})
        note = ok1.get("output", {}).get("note", "")
        logged = b.sql("SELECT output::text FROM action_calls WHERE call_id = %s" % b.q(ok1.get("call_id") or "-"))
        check("S19", "private output: Alice gets echo.peek's answer; the journal keeps {private: true}, never the answer",
              k1 == 200 and note.startswith("peek-") and logged is not None and "private" in logged and note not in logged,
              (k1, ok1, logged))

        # S20-S22: invitations by e-mail.
        mailpit = "http://127.0.0.1:" + b.CONF["STROMA_MAILPIT_LOCAL_PORT"]
        smtp = "smtp://bench:%s@%s-mailpit:1025" % (RUN, b.CONF["STROMA_BENCH_NAME"])
        alice.call("capability.enable", {"node": acme, "capability": "mail", "settings": {"from": "acme-%s@example.com" % RUN},
                                         "account": {"smtp_url": smtp}})
        circle_b = g.create(alice, "Circle B %s" % RUN, "circle", acme)
        room_b = g.room_of(alice, circle_b)
        dan_mail, other_mail = "dan-%s@example.com" % RUN, "someone-%s@example.com" % RUN
        i1, oi1 = alice.call("member.invite", {"node": circle_b, "email": dan_mail, "role": "crew"})
        i2, oi2 = alice.call("member.invite", {"node": circle_b, "email": other_mail, "role": "crew"})
        i3, oi3 = bob.call("member.invite", {"node": circle_b, "email": dan_mail, "role": "crew"})

        def token_for(addr):
            s, body = b.http("GET", mailpit + "/api/v1/messages?limit=200")
            for m in (body.get("messages", []) if s == 200 else []):
                if any(t.get("Address") == addr for t in m.get("To") or []):
                    s2, full = b.http("GET", mailpit + "/api/v1/message/%s" % m["ID"])
                    found = re.search(r"/invite/([0-9a-f]{32}\.[0-9a-f]{64})", (full or {}).get("Text", ""))
                    if found:
                        return found.group(1)
            return None

        tok_dan = b.wait_for(lambda: token_for(dan_mail), 60, 2)
        tok_other = b.wait_for(lambda: token_for(other_mail), 60, 2)
        delivery = oi1.get("output", {}).get("delivery", {})
        check("S20", "member.invite: Alice invites Dan's address as crew of Circle B: pending, the link sent with "
              "mail.send (done) and found in Mailpit; Bob (no grant there) refused",
              i1 == 200 and i2 == 200 and delivery.get("sent") is True and (delivery.get("mail") or {}).get("status") == "done"
              and bool(tok_dan) and bool(tok_other) and i3 == 403, (i1, oi1, i2, i3, oi3, bool(tok_dan), bool(tok_other)))
        a1, oa1 = dan.call("member.accept", {"token": tok_other or "x" * 40, "email": dan_mail})
        a2, oa2 = dan.call("member.accept", {"token": tok_dan or "x" * 40, "email": dan_mail})
        a3, oa3 = dan.call("member.accept", {"token": tok_dan or "x" * 40, "email": dan_mail})
        crew_b = az.can(dan, dan.id, "contribute", circle_b)
        dan_b = b.wait_for(lambda: az.stroma_invites(room_b, dan.id) > 0, 60, 1) if room_b else False
        check("S21", "member.accept: Dan with the link sent to another address: refused; with his own: crew of Circle B, "
              "invited to its room; the same link again: refused",
              a1 == 400 and "another address" in oa1.get("error", "") and a2 == 200 and crew_b.get("allowed") is True
              and dan_b and a3 == 400, (a1, oa1, a2, oa2, crew_b, dan_b, a3, oa3))
        inv_other = oi2.get("output", {}).get("invitation")
        v1, ov1 = alice.call("member.invite_revoke", {"node": circle_b, "invitation": inv_other or "0" * 32})
        v2, ov2 = dan.call("member.accept", {"token": tok_other or "x" * 40, "email": other_mail})
        leaked = int(b.sql("SELECT count(*) FROM action_calls WHERE action = 'member.accept' AND input::text LIKE %s"
                           % b.q("%" + (tok_dan or "-").split(".")[-1] + "%")) or 0)
        check("S22", "member.invite_revoke: the other link stops working; no token in the journal",
              v1 == 200 and v2 == 400 and "withdrawn" in ov2.get("error", "") and leaked == 0, (v1, ov1, v2, ov2, leaked))
        if room_b:
            rooms.append(room_b)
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
