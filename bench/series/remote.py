"""REMOTE series of the Stroma test bench (stroma-13, part B): nodes whose parent is held by another Stroma. Runs on
the server, as root, through bench/run.sh --series remote (which holds the bench lock), on the Stroma bench (server 1)
and the second server of bench/stroma2.conf (deployed first: bench/run.sh --conf bench/stroma2.conf --deploy), federated
with each other only. Both run [remote] refresh_secs = 5, stale_after_secs = 30 (bench/config/stroma.toml.in). The people
are server 1's (Alice owner, Bob member, Dan without a role); on server 2 they are remote users.

  R1  two servers, each Stroma with its transfer key, the bench's [remote] settings
  R2  the servers of an organisation: refused to Bob (member); Alice (owner) lists server 2, published in the
      organisation's room
  R3  offers refused: by Bob (not an owner of the team), to a server not listed; nothing recorded
  R4  Alice offers a child of the team to server 2; refused at server 2: the offer changed after signing, or signed by a
      key not trusted there; nothing written
  R5  accepted at server 2 (a new team below the remote team): done, the link active on both sides
  R6  Bob (member of the team on server 1) has his rights on the child at server 2 (/can), is invited to its room over
      federation and joins it; Dan has none
  R7  a role given at server 1 (Dan guest on the team) reaches the child within the delay; revoked, it goes
  R8  moving a team of server 2 below the remote team: refused to Bob, done for Alice (its owner); Bob's rights there
  R9  server 1's Stroma stopped: accepting an offer then is parent_unreachable, nothing written; past the threshold Bob
      is refused on the child and leaves its room; Stroma back: Bob's rights back
  R10 the link removed at server 1 (declared on one side only): Bob refused on that child at the next pass, the other
      link untouched
  R11 an offer withdrawn before it is accepted: refused_by_parent, nothing written at server 2
  R12 stroma rebuild at server 2: Postgres, ancestors and OpenFGA tuples agree; stroma remote list on both sides

Prints one line per check and a summary; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/remote-last.json.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
from transfer import Side, parse, openid_session  # noqa: E402

RUN = b.RUN_ID
results = []
CONF = "/config/stroma.toml"
REFRESH, STALE = 5, 30


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:300]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if not ok else ""),
          flush=True)
    return ok


def can(side, session, user, permission, key):
    s, body = b.http("GET", side.api + "/can?user=%s&permission=%s&node=%s" % (g.enc(user), permission, key),
                     token=session, timeout=60)
    return body.get("allowed") if s == 200 else None


def main():
    one = Side(b.BENCH)
    two_dir = os.path.join(os.environ.get("STROMA_BENCH2_HOME", "/opt/stroma-bench2"), "src", "bench")
    if not os.path.exists(os.path.join(two_dir, "bench.conf")):
        print("KO   R0   the second server is not deployed (bench/run.sh --conf bench/stroma2.conf --deploy)")
        return 1
    two = Side(two_dir)
    print("REMOTE series: %s <- %s (run %s)" % (one.domain, two.domain, RUN), flush=True)

    k1, k2 = one.key(), two.key()
    rc, out, _ = two.cli("remote", "list", "--config", CONF)
    settings = parse(out).get("settings") or {}
    check("R1", "two servers, each Stroma with its transfer key; [remote] refresh 5 s, threshold 30 s",
          len(k1) == 64 and len(k2) == 64 and k1 != k2 and rc == 0
          and settings == {"refresh_secs": REFRESH, "stale_after_secs": STALE}, (k1, k2, rc, out[:200]))

    alice, bob, dan = (g.Person(u) for u in ("alice", "bob", "dan"))
    people = [alice, bob, dan]
    stopped = False
    try:
        # R2: the servers of the organisation.
        org = g.create(alice, "Remote %s" % RUN, "organization")
        team = g.create(alice, "Workshop %s" % RUN, "team", org)
        s_bob, _ = alice.call("role.grant", {"node": team, "user": bob.id, "role": "member"})
        org_key, team_key = g.node(alice, org).get("key"), g.node(alice, team).get("key")
        org_room = g.room_of(alice, org)
        g.accept(alice, org_room)
        rc_b, out_b, _ = one.cli("remote", "servers", "--config", CONF, "--node", org, "--add", two.domain, "--key", k2,
                                 "--as", bob.id)
        none = one.sql("SELECT count(*) FROM remote_servers WHERE root = %s" % b.q(org_key))
        rc_a, out_a, _ = one.cli("remote", "servers", "--config", CONF, "--node", org, "--add", two.domain, "--key", k2,
                                 "--as", alice.id)
        listed = parse(out_a)
        state = alice.state(org_room, g.NS + ".servers") or {}
        check("R2", "servers of the organisation: refused to Bob (member, exit 1, nothing written); Alice lists server 2, "
              "published in the organisation's room",
              s_bob == 200 and rc_b == 1 and "not an owner" in (parse(out_b).get("refused") or "") and none == "0"
              and rc_a == 0 and [x.get("server") for x in listed.get("servers", [])] == [two.domain]
              and listed.get("published") and [x.get("server") for x in state.get("servers", [])] == [two.domain],
              (s_bob, rc_b, out_b[:200], none, rc_a, out_a[:300], state))

        # R3: refused offers.
        rc_1, out_1, _ = one.cli("remote", "offer", "--config", CONF, "--parent", team, "--server", two.domain,
                                 "--as", bob.id)
        rc_2, out_2, _ = one.cli("remote", "offer", "--config", CONF, "--parent", team, "--server", "elsewhere.example",
                                 "--as", alice.id)
        links = one.sql("SELECT count(*) FROM remote_links WHERE node = %s" % b.q(team_key))
        check("R3", "offers refused: by Bob (not an owner of the team), to a server not listed; nothing recorded",
              rc_1 == 1 and "not an owner" in out_1 and rc_2 == 1 and "not among the servers" in out_2 and links == "0",
              (rc_1, out_1[:200], rc_2, out_2[:200], links))

        def offer(node=None):
            args = ["remote", "offer", "--config", CONF, "--parent", team, "--server", two.domain, "--as", alice.id]
            if node:
                args += ["--node", node]
            rc, out, err = one.cli(*args)
            return parse(out) if rc == 0 else {"rc": rc, "out": out[:200], "err": err[:200]}

        def accept(doc, *args, trust=True, who=alice):
            extra = ["--trust", k1] if trust else []
            rc, out, _ = two.cli("remote", "accept", "--config", CONF, "--offer", "-", "--as", who.id, *extra, *args,
                                 stdin=json.dumps(doc))
            return rc, parse(out)

        # R4: an offer; refused when changed or not trusted.
        o1 = offer()
        changed = json.loads(json.dumps(o1))
        changed["child_kinds"] = ["organization"]
        name = "Branch %s" % RUN
        rc_c, out_c = accept(changed, "--name", name, "--kind", "organization")
        rc_u, out_u = accept(o1, "--name", name, "--kind", "team", trust=False)
        written = two.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q(name))
        check("R4", "Alice offers a child of the team to server 2 (signed by server 1); refused at server 2: changed after "
              "signing, or signed by a key not trusted; nothing written",
              o1.get("format") == "stroma.remote.offer.v1" and (o1.get("signature") or {}).get("key") == k1
              and rc_c == 1 and "bad signature" in (out_c.get("reason") or "") and rc_u == 1
              and "not trusted" in (out_u.get("reason") or "") and written == "0", (o1, out_c, out_u, written))

        # R5: accepted.
        rc, out = accept(o1, "--name", name, "--kind", "team")
        child = out.get("node") or ""
        lid = o1.get("id", "")
        side1 = one.sql("SELECT state || ' ' || coalesce(remote_node, '') FROM remote_links WHERE id = %s" % b.q(lid))
        side2 = two.sql("SELECT state || ' ' || remote_node FROM remote_links WHERE id = %s" % b.q(lid))
        check("R5", "accepted at server 2: a new team below the remote team, written once server 1 confirmed; the link "
              "active on both sides",
              rc == 0 and out.get("status") == "done" and child and side1 == "active " + child
              and side2 == "active " + team_key, (rc, out, side1, side2))

        # R6: Bob's rights on the child at server 2, his invitation over federation.
        session2 = openid_session(alice, two)
        t0 = time.time()
        got = b.wait_for(lambda: can(two, session2, bob.id, "contribute", child), REFRESH + 40, 1)
        delay = round(time.time() - t0)
        dan_none = can(two, session2, dan.id, "view", child) is False

        def child_room():
            s, body = b.http("GET", two.api + "/nodes/" + child, token=session2)
            return body.get("room_id") if s == 200 else None
        room = b.wait_for(child_room, 90, 2)
        joined = room and b.wait_for(lambda: bob.join(room), 90, 3)
        alice_in = room and b.wait_for(lambda: alice.join(room), 60, 3)
        check("R6", "Bob (member of the team on server 1) contributes to the child at server 2 (in %ss), is invited to "
              "its room over federation and joins it; Dan has no right there" % delay,
              got and dan_none and joined and alice_in, (got, delay, dan_none, room, joined, alice_in))

        # R7: a role given at server 1 reaches the child within the delay; revoked, it goes.
        alice.call("role.grant", {"node": team, "user": dan.id, "role": "guest"})
        t0 = time.time()
        came = b.wait_for(lambda: can(two, session2, dan.id, "view", child), REFRESH + 20, 1)
        d_in = round(time.time() - t0)
        alice.call("role.revoke", {"node": team, "user": dan.id})
        t0 = time.time()
        went = b.wait_for(lambda: can(two, session2, dan.id, "view", child) is False, REFRESH + 20, 1)
        d_out = round(time.time() - t0)
        check("R7", "Dan made guest of the team at server 1: he sees the child at server 2 in %ss; revoked, in %ss "
              "(refresh %ss)" % (d_in, d_out, REFRESH), came and went, (came, d_in, went, d_out))

        # R8: a team of server 2 moved below the remote team.
        s_l, out_l = b.http("POST", two.api + "/actions/space.create", {"name": "Local %s" % RUN, "kind": "organization"},
                            token=session2, timeout=60)
        local = (out_l or {}).get("node")
        s_m, out_m = b.http("POST", two.api + "/actions/space.create",
                            {"name": "Moved %s" % RUN, "kind": "team", "parent": local}, token=session2, timeout=60)
        moved = (out_m or {}).get("node")
        moved_key = (b.http("GET", two.api + "/nodes/" + str(moved), token=session2)[1] or {}).get("key", "")
        o2 = offer(moved_key)
        rc_mb, out_mb = accept(o2, "--node", moved_key, who=bob)
        rc_ma, out_ma = accept(o2, "--node", moved_key)
        edges = two.sql("SELECT count(*) FROM edges WHERE child = %s" % b.q(moved_key))
        bob_moved = b.wait_for(lambda: can(two, session2, bob.id, "contribute", moved_key), REFRESH + 30, 1)
        check("R8", "moving a team of server 2 below the remote team: refused to Bob, done for Alice (its owner), no "
              "local parent left; Bob contributes there",
              s_l == 200 and s_m == 200 and rc_mb == 1 and "not an owner" in (out_mb.get("reason") or "")
              and rc_ma == 0 and out_ma.get("status") == "done" and edges == "0" and bob_moved,
              (s_l, out_l, s_m, out_m, out_mb, out_ma, edges, bob_moved))

        # R9: server 1's Stroma stopped.
        o3 = offer()
        one.dc("stop", "stroma")
        stopped = True
        t_stop = time.time()
        down_name = "Down %s" % RUN
        rc_d, out_d = accept(o3, "--name", down_name, "--kind", "team")
        nothing = two.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q(down_name))
        still = can(two, session2, bob.id, "contribute", child)
        gone = b.wait_for(lambda: can(two, session2, bob.id, "contribute", child) is False, STALE + REFRESH + 40, 2)
        after = round(time.time() - t_stop)
        left = b.wait_for(lambda: (alice.state(room, "m.room.member", bob.id) or {}).get("membership") in ("leave", "ban"),
                          60, 2)
        stale = two.sql("SELECT stale FROM remote_links WHERE id = %s" % b.q(lid))
        one.dc("start", "stroma")
        stopped = False
        b.wait_for(lambda: b.http("GET", "http://127.0.0.1:%s/readyz" % one.conf["STROMA_DAEMON_LOCAL_PORT"])[0] == 200,
                   120, 2)
        for p in people:
            p.sign_in_stroma()
        back = b.wait_for(lambda: can(two, session2, bob.id, "contribute", child), REFRESH + 40, 2)
        check("R9", "server 1's Stroma stopped: an acceptance then is parent_unreachable, nothing written; Bob still in "
              "at first, refused on the child after %ss (threshold %ss) and out of its room; Stroma back: Bob back"
              % (after, STALE),
              rc_d == 1 and out_d.get("status") == "parent_unreachable" and nothing == "0" and still
              and gone and after >= STALE - 5 and left and stale == "t" and back,
              (rc_d, out_d, nothing, still, gone, after, left, stale, back))

        # R10: the link removed at server 1.
        rc_x, out_x, _ = one.cli("remote", "unlink", "--config", CONF, "--link", lid, "--as", alice.id)
        t0 = time.time()
        refused = b.wait_for(lambda: can(two, session2, bob.id, "contribute", child) is False, REFRESH + 20, 1)
        d_ref = round(time.time() - t0)
        err = two.sql("SELECT coalesce(last_error, '') FROM remote_links WHERE id = %s" % b.q(lid))
        other = can(two, session2, bob.id, "contribute", moved_key)
        check("R10", "the link removed at server 1 (now declared on one side only): Bob refused on that child in %ss, "
              "the reason recorded at server 2; the other link untouched" % d_ref,
              rc_x == 0 and refused and "refused by the parent" in err and other,
              (rc_x, out_x[:200], refused, err, other))

        # R11: an offer withdrawn before it is accepted.
        o4 = offer()
        one.cli("remote", "unlink", "--config", CONF, "--link", o4.get("id", "-"), "--as", alice.id)
        late = "Late %s" % RUN
        rc_l, out_l2 = accept(o4, "--name", late, "--kind", "team")
        nothing = two.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q(late))
        check("R11", "an offer withdrawn at server 1 before it is accepted: refused_by_parent, nothing written at "
              "server 2", rc_l == 1 and out_l2.get("status") == "refused_by_parent" and nothing == "0",
              (rc_l, out_l2, nothing))

        # R12: server 2 agrees with itself; both sides list their links.
        rc, out, _ = two.cli("rebuild", "--config", CONF)
        rc1, l1, _ = one.cli("remote", "list", "--config", CONF)
        rc2, l2, _ = two.cli("remote", "list", "--config", CONF)
        states1 = {x.get("id"): x.get("state") for x in parse(l1).get("links", [])}
        states2 = {x.get("id"): x.get("state") for x in parse(l2).get("links", [])}
        check("R12", "stroma rebuild at server 2 agrees; stroma remote list on both sides (the removed link unlinked at "
              "server 1, still active at server 2 where it is refused)",
              rc == 0 and rc1 == 0 and rc2 == 0 and states1.get(lid) == "unlinked" and states2.get(lid) == "active"
              and states1.get(o2.get("id")) == "active", (rc, out[:200], states1, states2))
    finally:
        if stopped:
            one.dc("start", "stroma")
        for p in people:
            p.logout()

    ok = sum(1 for r in results if r["ok"])
    print("REMOTE: %d/%d ok" % (ok, len(results)), flush=True)
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "remote-last.json"), "w", encoding="utf-8") as fh:
        json.dump({"run": RUN, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "results": results}, fh,
                  indent=1)
    return 0 if ok == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
