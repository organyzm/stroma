"""TRANSFER series of the Stroma test bench (stroma-13, part A): a branch moved from one Stroma to another. Runs on the
server, as root, through bench/run.sh --series transfer (which holds the bench lock), on the Stroma bench (server 1) and
the second server of bench/stroma2.conf (deployed first: bench/run.sh --conf bench/stroma2.conf --deploy), federated with
each other only. The people are server 1's (Alice owner, Bob member, Carla guest, Dan without a role); on server 2 they
are remote users, signed in to its Stroma with their server's OpenID tokens.

  T1  two servers: each serves its well-known, server 2 answers over federation, each Stroma has its transfer key
  T2  on server 1: an organisation (Alice owner, Carla guest), a team (Bob member) with a project, a folder; mail on the
      team with its account, echo on the project; Alice writes in the organisation's room
  T3  refused: Bob (member, not an owner) exports the organisation: exit 1, nothing frozen, nothing recorded
  T4  Alice exports it: a signed package (4 nodes, 3 old rooms, the journal, echo's data, mail's account by its field
      name only, never its value); the organisation frozen: archived, its room read-only
  T5  refused at server 2: the package changed after signing (Dan made owner), or signed by a key not trusted: nothing
      written
  T6  dry run at server 2: 4 new nodes, nothing written
  T7  --apply at server 2: same keys, the transfer recorded; replayed: nothing written
  T8  same rights: every person x node x permission answered by server 2 (Alice signed in with her server-1 OpenID
      token) as server 1 answered before the export
  T9  new rooms at server 2, each naming its old room as predecessor (m.room.create); Alice, on server 1, invited over
      federation, joins the new organisation's room
  T10 receipt (server 2) and close (server 1): a tombstone in each old room pointing to its new room
  T11 history readable: Alice still reads her message in the old room; server 2 has the source's journal (the
      organisation's space.create); echo at server 2 received the project's data
  T12 old branch read-only: Alice's message in the old team room refused; a space under the old team refused (archived);
      restoring the old organisation refused (transferred)
  T13 rollback: a team of another organisation exported by Alice (owner from above: her role brought onto the team),
      frozen, then rolled back: writable again (Bob creates a task under it)
  T14 purge: refused within the retention; purge --now: mail's account erased at server 1
  T15 stroma rebuild at server 2: Postgres, ancestors and OpenFGA tuples agree

Prints one line per check and a summary; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/transfer-last.json.
"""
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402  (Person, enc, node, create, room_of, accept)

RUN = b.RUN_ID
results = []
PERMISSIONS = ["view", "contribute", "manage", "grant", "moderate"]
SECRET = "smtp://transfer-%s:S3cret-%s@mailpit:1025" % (RUN, RUN)


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:300]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if not ok else ""),
          flush=True)
    return ok


class Side:
    """One server of the bench: its conf, its compose project, its daemon's loopback API."""

    def __init__(self, bench_dir):
        self.bench = bench_dir
        self.conf = b.env_file(os.path.join(bench_dir, "bench.conf"))
        self.domain = self.conf["STROMA_BENCH_DOMAIN"]
        self.hs = "https://matrix." + self.domain
        self.api = "http://127.0.0.1:%s/_stroma/v0" % self.conf["STROMA_DAEMON_LOCAL_PORT"]
        self.stroma = "@%s:%s" % (self.conf.get("STROMA_SENDER") or "stroma", self.domain)

    def dc(self, *args, stdin=None, check=True):
        cmd = ["docker", "compose", "--project-directory", self.bench, "-f", os.path.join(self.bench, "compose.yaml"),
               "--env-file", os.path.join(self.bench, "bench.conf"), *args]
        return subprocess.run(cmd, input=stdin, check=check, capture_output=True, text=True, timeout=600)

    def cli(self, *args, stdin=None):
        p = self.dc("exec", "-T", "stroma", "stroma", *args, stdin=stdin, check=False)
        return p.returncode, p.stdout, p.stderr

    def sql(self, query):
        return self.dc("exec", "-T", "postgres", "psql", "-U", "bench", "-d", "stroma", "-At", "-v", "ON_ERROR_STOP=1",
                       "-c", query).stdout.strip()

    def key(self):
        rc, out, _ = self.cli("transfer", "key", "--config", "/config/stroma.toml")
        return out.strip() if rc == 0 else ""


def parse(text):
    try:
        return json.loads(text)
    except ValueError:
        return {"raw": text[:300]}


def openid_session(person, side):
    """A session at another server's Stroma, from the person's OpenID token (checked by that Stroma with her server)."""
    s, openid = person.mx("POST", "/user/%s/openid/request_token" % g.enc(person.id), {})
    s, body = b.http("POST", side.api + "/login/openid", openid, timeout=60)
    return body.get("token") if s == 200 else None


def rights(api, session, users, keys):
    out = {}
    for k in keys:
        for u in users:
            for p in PERMISSIONS:
                s, body = b.http("GET", api + "/can?user=%s&permission=%s&node=%s" % (g.enc(u), p, k), token=session,
                                 timeout=60)
                out["%s %s %s" % (k, u, p)] = body.get("allowed") if s == 200 else "status %s" % s
    return out


def main():
    one = Side(b.BENCH)
    two_dir = os.path.join(os.environ.get("STROMA_BENCH2_HOME", "/opt/stroma-bench2"), "src", "bench")
    if not os.path.exists(os.path.join(two_dir, "bench.conf")):
        print("KO   T0   the second server is not deployed (bench/run.sh --conf bench/stroma2.conf --deploy)")
        return 1
    two = Side(two_dir)
    print("TRANSFER series: %s -> %s (run %s)" % (one.domain, two.domain, RUN), flush=True)

    # T1: two servers, federated.
    s1, wk1 = b.http("GET", "https://%s/.well-known/matrix/server" % one.domain)
    s2, wk2 = b.http("GET", "https://%s/.well-known/matrix/server" % two.domain)
    # As another server reaches it: the server name, through its well-known (Synapse answers <server name>:443).
    s3, ver = b.http("GET", "https://%s/_matrix/federation/v1/version" % two.domain)
    k1, k2 = one.key(), two.key()
    check("T1", "two servers: well-knowns served, server 2 answers over federation, each Stroma has its transfer key",
          s1 == 200 and s2 == 200 and s3 == 200 and len(k1) == 64 and len(k2) == 64 and k1 != k2,
          (s1, wk1, s2, wk2, s3, ver, k1, k2))

    alice, bob, carla, dan = (g.Person(u) for u in ("alice", "bob", "carla", "dan"))
    people = [alice, bob, carla, dan]
    try:
        # T2: the branch on server 1.
        org = g.create(alice, "Transfer %s" % RUN, "organization")
        team = g.create(alice, "Web %s" % RUN, "team", org)
        project = g.create(alice, "Site %s" % RUN, "project", team)
        folder = g.create(alice, "Docs %s" % RUN, "folder", org)
        grants = [alice.call("role.grant", {"node": org, "user": carla.id, "role": "guest"})[0],
                  alice.call("role.grant", {"node": team, "user": bob.id, "role": "member"})[0]]
        s_mail, out_mail = alice.call("capability.enable", {"node": team, "capability": "mail",
                                                             "settings": {"from": "web-%s@%s" % (RUN, b.DOMAIN)},
                                                             "account": {"smtp_url": SECRET}})
        s_echo, out_echo = alice.call("capability.enable", {"node": project, "capability": "echo"})
        org_room, team_room, project_room = (g.room_of(alice, n) for n in (org, team, project))
        for room in (org_room, team_room, project_room):
            g.accept(alice, room)
        hello = "Before the transfer %s" % RUN
        sent = alice.send(org_room, hello)
        keys = {n: g.node(alice, n).get("key") for n in (org, team, project, folder)}
        check("T2", "server 1: organisation, team (Bob member), project, folder; mail with its account on the team, echo "
              "on the project; Alice writes in the organisation's room",
              all(s == 200 for s in grants) and s_mail == 200 and s_echo == 200 and org_room and team_room
              and project_room and sent == 200 and all(keys.values()),
              (grants, s_mail, out_mail, s_echo, out_echo, org_room, team_room, project_room, sent, keys))
        org_key = keys[org]

        # Rights before the export, as server 1 answers them.
        users = [p.id for p in people]
        before = rights(g.API, alice.session, users, list(keys.values()))

        # T3: refused, Bob is not an owner.
        rc, out, err = one.cli("export", "--config", "/config/stroma.toml", "--node", org, "--as", bob.id, "--out", "-")
        rep = parse(err)
        held = one.sql("SELECT count(*) FROM transfers WHERE root = %s" % b.q(org_key))
        check("T3", "refused: Bob (member) exports the organisation: exit 1, not an owner, nothing frozen nor recorded",
              rc == 1 and "not an owner" in (rep.get("refused") or "") and not out.strip()
              and not g.node(alice, org).get("archived") and held == "0", (rc, rep, out[:100], held))

        # T4: Alice exports it.
        rc, package, err = one.cli("export", "--config", "/config/stroma.toml", "--node", org, "--as", alice.id,
                                   "--out", "-")
        rep = parse(err)
        pkg = parse(package)
        nodes = (pkg.get("import") or {}).get("nodes") or []
        preds = [n.get("predecessor") for n in nodes if n.get("predecessor")]
        actions = [h.get("action") for h in pkg.get("history") or []]
        echo_data = [c for c in pkg.get("capability_data") or [] if c.get("capability") == "echo"]

        def read_only():
            pl = alice.state(org_room, "m.room.power_levels") or {}
            return pl.get("events_default") == 100 and g.node(alice, org).get("archived")
        frozen = b.wait_for(read_only, 60, 1)
        check("T4", "Alice exports it: a signed package (4 nodes, 3 old rooms, the journal, echo's data, mail's account "
              "by its field name only); the organisation frozen (archived, room read-only)",
              rc == 0 and rep.get("ok") and (pkg.get("signature") or {}).get("key") == k1 and len(nodes) == 4
              and sorted(preds) == sorted([org_room, team_room, project_room]) and "space.create" in actions
              and len(echo_data) == 1 and echo_data[0].get("data", {}).get("marker") == "echo:" + keys[project]
              and [s.get("fields") for s in pkg.get("secrets", [])] == [["smtp_url"]]
              and SECRET not in package and "S3cret" not in package and frozen,
              (rc, rep, len(nodes), preds, actions[:5], echo_data, pkg.get("secrets"), frozen))

        # T5: refused at server 2, changed or not trusted.
        tampered = json.loads(package)
        for n in tampered["import"]["nodes"]:
            if n["id"] == org_key:
                n["roles"][dan.id] = "owner"
        rc_t, out_t, _ = two.cli("import", "--config", "/config/stroma.toml", "--file", "-", "--trust", k1, "--apply",
                                 stdin=json.dumps(tampered))
        rc_u, out_u, _ = two.cli("import", "--config", "/config/stroma.toml", "--file", "-", "--apply", stdin=package)
        none = two.sql("SELECT count(*) FROM nodes WHERE key = %s" % b.q(org_key))
        check("T5", "refused at server 2: the package changed after signing (Dan made owner), or signed by a key not "
              "trusted there: nothing written",
              rc_t == 1 and "bad signature" in (parse(out_t).get("refused") or "") and rc_u == 1
              and "not trusted" in (parse(out_u).get("refused") or "") and none == "0",
              (rc_t, out_t[:200], rc_u, out_u[:200], none))

        # T6: dry run.
        rc, out, _ = two.cli("import", "--config", "/config/stroma.toml", "--file", "-", "--trust", k1, stdin=package)
        rep = parse(out)
        groups = (rep.get("import") or {}).get("groups") or []
        states = [n.get("state") for gr in groups for n in gr.get("nodes", [])]
        none = two.sql("SELECT count(*) FROM nodes WHERE key = %s" % b.q(org_key))
        check("T6", "dry run at server 2: 4 new nodes, nothing written", rc == 0 and states.count("new") == 4
              and none == "0", (rc, out[:300], none))

        # T7: applied, then replayed.
        rc, out, _ = two.cli("import", "--config", "/config/stroma.toml", "--file", "-", "--trust", k1, "--apply",
                             stdin=package)
        rep = parse(out)
        written = (rep.get("import") or {}).get("written")
        cap_import = rep.get("capability_data")
        same = two.sql("SELECT count(*) FROM nodes WHERE key = ANY(ARRAY[%s])" % ",".join(b.q(k) for k in keys.values()))
        recorded = two.sql("SELECT state FROM transfers WHERE package_id = %s" % b.q(pkg.get("id", "")))
        rc2, out2, _ = two.cli("import", "--config", "/config/stroma.toml", "--file", "-", "--trust", k1, "--apply",
                               stdin=package)
        check("T7", "--apply at server 2: the same keys, the transfer recorded; replayed: nothing written",
              rc == 0 and written and same == "4" and recorded == "imported" and rc2 == 0
              and (parse(out2).get("import") or {}).get("written") == 0, (rc, out[:300], same, recorded, rc2, out2[:200]))

        # T8: the same rights, answered by server 2.
        session2 = openid_session(alice, two)
        after = {}
        if session2:
            b.wait_for(lambda: b.http("GET", two.api + "/nodes/" + org_key, token=session2)[0] == 200, 60, 1)
            after = rights(two.api, session2, users, list(keys.values()))
        diff = {k: (before[k], after.get(k)) for k in before if before[k] != after.get(k)}
        check("T8", "same rights: %d answers (person x node x permission) of server 2, Alice signed in with her server-1 "
              "OpenID token, as server 1 answered before the export" % len(before),
              session2 and not diff and len(before) == 4 * 4 * len(PERMISSIONS), (bool(session2), list(diff.items())[:6]))

        # T9: new rooms with their predecessor; Alice joins over federation.
        def new_room(key):
            s, body = b.http("GET", two.api + "/nodes/" + key, token=session2)
            return body.get("room_id") if s == 200 else None
        new = {k: b.wait_for(lambda k=k: new_room(k), 90, 2) for k in (org_key, keys[team], keys[project])}
        joined = new.get(org_key) and b.wait_for(lambda: alice.join(new[org_key]), 90, 3)
        create = alice.state(new[org_key], "m.room.create") if joined else {}
        check("T9", "new rooms at server 2 naming their old room as predecessor; Alice (server 1) joins the new "
              "organisation's room over federation",
              all(new.values()) and joined and (create or {}).get("predecessor", {}).get("room_id") == org_room,
              (new, joined, create))

        # T10: receipt and close.
        rc, receipt, err_r = two.cli("transfer", "receipt", "--config", "/config/stroma.toml", "--package", pkg["id"])
        rc2, out2, _ = one.cli("transfer", "close", "--config", "/config/stroma.toml", "--receipt", "/dev/stdin",
                               "--trust", k2, stdin=receipt)
        closed = parse(out2)
        stones = {r: (alice.state(r, "m.room.tombstone") or {}).get("replacement_room")
                  for r in (org_room, team_room, project_room)}
        check("T10", "receipt (server 2) and close (server 1): a tombstone in each old room pointing to its new room",
              rc == 0 and rc2 == 0 and closed.get("tombstones") == 3 and stones[org_room] == new[org_key]
              and stones[team_room] == new[keys[team]] and stones[project_room] == new[keys[project]],
              (rc, rc2, closed.get("tombstones"), stones, new, err_r[:100], out2[:100]))

        # T11: history readable.
        s, msgs = alice.mx("GET", "/rooms/%s/messages?dir=b&limit=50" % g.enc(org_room))
        bodies = [e.get("content", {}).get("body") for e in msgs.get("chunk", [])]
        rc, hist, _ = two.cli("transfer", "history", "--config", "/config/stroma.toml", "--package", pkg["id"])
        hist = parse(hist)
        s_e, echo2 = b.http("GET", "http://127.0.0.1:%s/transfer/imported" % two.conf["STROMA_ECHO_LOCAL_PORT"])
        got = [i for i in echo2.get("imported", []) if i.get("package") == pkg["id"]]
        check("T11", "history readable: Alice reads her message in the old room; server 2 has the source's journal; echo "
              "at server 2 received the project's data",
              hello in bodies and isinstance(hist, list) and any(h.get("action") == "space.create" for h in hist)
              and len(got) == 1 and got[0].get("data", {}).get("marker") == "echo:" + keys[project],
              (hello in bodies, len(hist) if isinstance(hist, list) else hist, s_e, got, cap_import))

        # T12: the old branch is read-only.
        s_msg = alice.send(team_room, "After the transfer %s" % RUN)
        s_sub, out_sub = alice.call("space.create", {"name": "Late %s" % RUN, "kind": "task", "parent": team})
        s_res, out_res = alice.call("space.restore", {"node": org})
        check("T12", "old branch read-only: a message in the old team room refused, a space under the old team refused, "
              "restoring the old organisation refused (transferred)",
              s_msg == 403 and s_sub >= 400 and s_res >= 400 and "transferred" in json.dumps(out_res),
              (s_msg, s_sub, out_sub, s_res, out_res))

        # T13: rollback of a team exported from below an organisation.
        org2 = g.create(alice, "Stay %s" % RUN, "organization")
        team2 = g.create(alice, "Ops %s" % RUN, "team", org2)
        alice.call("role.grant", {"node": team2, "user": bob.id, "role": "member"})
        rc, package2, err2 = one.cli("export", "--config", "/config/stroma.toml", "--node", team2, "--as", alice.id,
                                     "--out", "-")
        rep2, pkg2 = parse(err2), parse(package2)
        root2 = [n for n in pkg2.get("import", {}).get("nodes", []) if not n.get("parents")]
        archived2 = b.wait_for(lambda: g.node(alice, team2).get("archived"), 30, 1)
        rc_rb, out_rb, _ = one.cli("transfer", "rollback", "--config", "/config/stroma.toml", "--package",
                                   pkg2.get("id", "-"))
        restored = b.wait_for(lambda: not g.node(alice, team2).get("archived"), 30, 1)
        s_task, _ = bob.call("space.create", {"name": "Back %s" % RUN, "kind": "task", "parent": team2})
        check("T13", "rollback: a team exported from below its organisation (Alice's owner role brought onto it), "
              "frozen, rolled back: writable again (Bob creates a task under it)",
              rc == 0 and rep2.get("roles_inherited", 0) >= 1 and root2 and root2[0].get("roles", {}).get(alice.id)
              == "owner" and archived2 and rc_rb == 0 and restored and s_task == 200,
              (rc, rep2, root2[:1], archived2, rc_rb, out_rb[:200], restored, s_task))

        # T14: purge.
        rc_p, out_p, _ = one.cli("transfer", "purge", "--config", "/config/stroma.toml", "--package", pkg["id"])
        rc_n, out_n, _ = one.cli("transfer", "purge", "--config", "/config/stroma.toml", "--package", pkg["id"], "--now")
        left = one.sql("SELECT count(*) FROM capability_secrets WHERE scope = 'space' AND owner = %s" % b.q(keys[team]))
        check("T14", "purge: refused within the retention; purge --now: mail's account erased at server 1",
              rc_p == 1 and "rolled back" in out_p and rc_n == 0 and parse(out_n).get("accounts") == 1 and left == "0",
              (rc_p, out_p[:200], rc_n, out_n[:200], left))

        # T15: server 2 agrees with itself.
        rc, out, _ = two.cli("rebuild", "--config", "/config/stroma.toml")
        check("T15", "stroma rebuild at server 2: ancestors and OpenFGA tuples agree with Postgres", rc == 0, out[:300])
    finally:
        for p in people:
            p.logout()

    ok = sum(1 for r in results if r["ok"])
    print("TRANSFER: %d/%d ok" % (ok, len(results)), flush=True)
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "transfer-last.json"), "w", encoding="utf-8") as fh:
        json.dump({"run": RUN, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "results": results}, fh,
                  indent=1)
    return 0 if ok == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
