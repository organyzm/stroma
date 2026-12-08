#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""APPROVAL series of the Stroma test bench (stroma-06-approval). Runs on the server, as root, through
bench/run.sh --series approval (which holds the bench lock). The encrypted part runs in the node container of the
REQUESTS series (requests-client.mjs, mode approval: matrix-js-sdk with its Rust crypto, as Element Web).

The bench's model (bench/config/model.yaml) lets a member ask space.archive, space.rename and space.set_kind and
makes them wait for someone who holds manage: space.archive with the default flow (ask, remind after 48 h, expire
after 7 days), space.rename with the same flow and delays of seconds, space.set_kind with the test flow
bench/decides (bench/config/flow-decides.yaml), which tries to approve. Alice owns the run's tree, Bob is a member,
Eve is an agent ([agents] users) whose identity Alice vouches for, so that rule R3 lets her through and the core
itself judges her decision.
  P1  set-up: Alice and Bob verified by Stroma, Eve vouched for by Alice
  P2  Bob asks to archive Dupont from his verified device: held, waiting for Alice
  P3  Alice is asked in her encrypted command room (reply approve or reject)
  P4  Eve (agent) answers yes: refused by the core (an agent never approves)
  P5  a yes from a device of Alice she did not verify: refused by R3 (device_unsigned), no decision
  P6  Alice replies oui to Stroma's message from her verified device: approved, Dupont archived
  P7  Bob is told: approved by Alice, done
  P8  reminder: nobody decides on Bob's rename, Alice is reminded (remind_after)
  P9  expiry: the rename expires at its deadline (expire_after), Bob is told, a late yes is refused
  P10 the test flow tries to approve: refused by the core; it then cancels the wait, Bob is told
  P11 Alice (already manage) archives from her device: done at once
  P12 Postgres: the archive's held call done, decided by Alice from a verified device; its history (held, solicited,
      refused, approved, done); the decision is a journaled call (approval.decide), Eve's attempt journaled as denied
  P13 Postgres: the test flow's decision recorded as refused (flow:bench/decides), the call cancelled, the kind unchanged
  P14 Postgres: the rename solicited, reminded, expired (journaled denied), the name unchanged
  P15 dry run: Bob's preview of an archive says it will be held and that Alice will be asked
  P16 journal in the space: the decision's line in Dupont's room (approval.decide by Alice, done, approved), no input

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/approval-last.json.
"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
import requests as rq  # noqa: E402  (the REQUESTS series: its encrypted client and helpers)

RUN = b.RUN_ID
results = rq.results
check = rq.check


def events(call_id):
    # Tabs between the fields: Matrix IDs and flow names contain colons.
    out = b.sql("SELECT string_agg(event || E'\\t' || coalesce(by_user, '') || E'\\t' || coalesce(detail, ''), E'\\n' "
                "ORDER BY id) FROM held_log WHERE call_id = %s" % b.q(call_id or "-"))
    return [line.split("\t", 2) for line in (out or "").splitlines()]


def held(call_id):
    row = b.sql("SELECT json_build_object('state', state, 'decided_by', decided_by, 'flow', flow, 'note', note)::text "
                "FROM held_calls WHERE call_id = %s" % b.q(call_id or "-"))
    return json.loads(row) if row else {}


def main():
    alice, bob, eve = g.Person("alice"), g.Person("bob"), g.Person("eve")
    root = None
    try:
        root = g.create(alice, "Approval %s" % RUN, "organization")
        clients = g.create(alice, "Clients %s" % RUN, "folder", root)
        made = {name: g.create(alice, "%s %s" % (name.capitalize(), RUN), "project", clients)
                for name in ("dupont", "atelier", "kinds", "direct", "preview")}
        s, out = alice.call("role.grant", {"node": root, "user": bob.id, "role": "member"})
        if s != 200:
            raise RuntimeError("grant: %s %s" % (s, out))
        dupont_room = g.room_of(alice, made["dupont"])
        g.accept(alice, dupont_room)
        rooms = {}
        for p in (alice, bob, eve):
            _, rooms[p.user], _ = rq.secure_room(p)
            if rooms[p.user]:
                g.accept(p, rooms[p.user])
        # Eve leaves this series as REQUESTS expects her: no identity Stroma trusts (also after a failed run).
        b.sql("DELETE FROM request_identities WHERE user_id = %s" % b.q(eve.id))

        rq.node_client()
        plan = {"mode": "approval", "ns": g.NS, "rooms": rooms, "root": root, "dupont": made["dupont"],
                "atelier": made["atelier"], "kinds_node": made["kinds"], "other_kind": "deliverable",
                "direct": made["direct"]}
        facts = rq.run_client(plan, users=("alice", "bob", "eve"))
        b.sql("DELETE FROM request_identities WHERE user_id = %s" % b.q(eve.id))

        # P12: the archive in Postgres.
        a = held(facts.get("archive_call"))
        ev = events(facts.get("archive_call"))
        names = [e[0] for e in ev]
        refused_eve = [e for e in ev if e[0] == "refused" and e[1] == eve.id and "agent never approves" in e[2]]
        decider = a.get("decided_by") or {}
        decision_row = b.sql("SELECT status || ',' || actor || ',' || coalesce(actor_proof->>'identity', '') FROM action_calls "
                             "WHERE call_id = %s" % b.q(facts.get("decision_call") or "-"))
        eve_row = b.sql("SELECT count(*) FROM action_calls WHERE action = 'approval.decide' AND actor = %s AND status = 'denied' "
                        "AND input->>'call' = %s" % (b.q(eve.id), b.q(facts.get("archive_call") or "-")))
        original = b.sql("SELECT status FROM action_calls WHERE call_id = %s" % b.q(facts.get("archive_call") or "-"))
        archived = g.node(alice, made["dupont"]).get("archived")
        check("P12", "Postgres: the held archive is done, decided by Alice from a verified device; history held, solicited, "
              "refused (Eve), approved, done; the decision journaled (approval.decide), Eve's attempt denied",
              a.get("state") == "done" and decider.get("user") == alice.id
              and (decider.get("proof") or {}).get("identity") == "verified"
              and all(x in names for x in ("held", "solicited", "approved", "done")) and refused_eve
              and names.index("approved") > names.index("refused")
              and decision_row == "done,%s,verified" % alice.id and eve_row == "1" and original == "done" and archived,
              {"held": a, "events": ev, "decision": decision_row, "eve": eve_row, "original": original, "archived": archived})

        # P13: the test flow.
        k = held(facts.get("kind_call"))
        kev = events(facts.get("kind_call"))
        flow_refused = [e for e in kev if e[0] == "refused" and e[1] == "flow:bench/decides" and "never decides" in e[2]]
        kind_now = g.node(alice, made["kinds"]).get("kind")
        check("P13", "Postgres: the test flow's decision is recorded as refused by the core (flow:bench/decides), the call "
              "cancelled, never run (kind unchanged)",
              flow_refused and k.get("state") == "cancelled" and k.get("flow") == "bench/decides" and kind_now == "project"
              and "approved" not in [e[0] for e in kev],
              {"held": k, "events": kev, "kind": kind_now})

        # P14: reminder and expiry.
        r = held(facts.get("rename_call"))
        rnames = [e[0] for e in events(facts.get("rename_call"))]
        rstatus = b.sql("SELECT status FROM action_calls WHERE call_id = %s" % b.q(facts.get("rename_call") or "-"))
        name_now = g.node(alice, made["atelier"]).get("name")
        check("P14", "Postgres: the rename was solicited, reminded, then expired (journaled denied); the name is unchanged",
              r.get("state") == "expired" and all(x in rnames for x in ("solicited", "reminded", "expired"))
              and rstatus == "denied" and name_now == "Atelier %s" % RUN,
              {"held": r, "events": rnames, "status": rstatus, "name": name_now})

        # P15: dry run.
        s, pv = bob.api("POST", "/preview/space.archive", {"node": made["preview"]})
        gate = (pv or {}).get("gate") or {}
        check("P15", "dry run: Bob's archive would be held (manage) and Alice asked; nothing is held by a preview",
              s == 200 and gate.get("decision") == "hold" and gate.get("approver") == "manage"
              and gate.get("approvers") == [alice.id] and not g.node(alice, made["preview"]).get("archived")
              and b.sql("SELECT count(*) FROM held_calls WHERE input->>'node' = %s" % b.q(made["preview"])) == "0",
              (s, pv))

        # P16: the journal line of the decision in the space.
        lines = [e["content"] for e in alice.notices(dupont_room) if (g.NS + ".call.v1") in e.get("content", {})]
        mine = [x for x in lines if x[g.NS + ".call.v1"].get("call_id") == facts.get("decision_call")]
        clean = all("oui" not in json.dumps(x) for x in mine)
        c = mine[0][g.NS + ".call.v1"] if mine else {}
        check("P16", "journal in the space: the decision's line in Dupont's room (approval.decide by Alice, done, approved), "
              "never the input",
              len(mine) == 1 and c.get("action") == "approval.decide" and c.get("user") == alice.id
              and c.get("status") == "done" and c.get("code") == "approved" and clean,
              {"mine": mine, "lines": len(lines)})
    except Exception as err:  # noqa: BLE001
        check("P99", "the series ran to the end", False, repr(err))
    finally:
        if root:
            alice.call("space.archive", {"node": root})
        for p in (alice, bob, eve):
            p.logout()
    ok = sum(1 for x in results if x["ok"])
    with open(os.path.join(b.HOME, "state", "approval-last.json"), "w") as f:
        json.dump({"run": RUN, "results": results}, f, indent=1)
    print("RESUME APPROVAL: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


if __name__ == "__main__":
    main()
