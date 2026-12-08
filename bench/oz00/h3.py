#!/usr/bin/env python3
# oz-stroma-00 (throwaway), hypothesis 3: with stroma/default, how many rooms does a person enter for a role on the
# root of 200 hydrated nodes (organization > 10 teams > 189 projects, all hydrate: always)? Server side (root).
import json, os, sys, time
sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b  # noqa: E402
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from h1 import P, out  # noqa: E402


def syn(q):
    return b.dc("exec", "-T", "postgres", "psql", "-U", "bench", "-d", "synapse", "-At", "-c", q).stdout.strip()


def count(user, rooms):
    lst = ",".join(b.q(r) for r in rooms)
    return syn("SELECT membership, count(*) FROM local_current_membership WHERE user_id=%s AND room_id IN (%s) "
               "GROUP BY 1 ORDER BY 1" % (b.q(user), lst)).replace("\n", " ")


def main():
    alice, bob, carla = P("alice"), P("bob"), P("carla")
    alice.stroma()
    t0 = time.time()
    s, root = alice.call("space.create", {"name": "H3 racine %d" % int(t0), "kind": "organization"})
    root = root["node"]
    nodes = [root]
    teams = []
    for i in range(10):
        s, t = alice.call("space.create", {"name": "Equipe %02d" % i, "kind": "team", "parent": root})
        teams.append(t["node"]); nodes.append(t["node"])
    for j in range(189):
        s, p = alice.call("space.create", {"name": "Projet %03d" % j, "kind": "project", "parent": teams[j % 10]})
        if s != 200:
            out("CREATE FAILED", [s, p]); break
        nodes.append(p["node"])
    t1 = time.time()
    out("CREATED", {"nodes": len(nodes), "seconds": round(t1 - t0, 1)})
    keys = [n.split("~")[-1] for n in nodes]  # the API gives ids (slug~key); Postgres keys
    lst = ",".join(b.q(n) for n in keys)

    def ready():
        return int(b.sql("SELECT count(*) FROM nodes WHERE key IN (%s) AND hydration='ready'" % lst))
    b.wait_for(lambda: ready() >= len(nodes), 1800, 5)
    t2 = time.time()
    rooms = b.sql("SELECT room_id FROM nodes WHERE key IN (%s) AND room_id IS NOT NULL" % lst).split()
    out("HYDRATED", {"rooms": len(rooms), "seconds_after_create": round(t2 - t1, 1)})
    time.sleep(10)
    out("ALICE (owner of root, creator of all)", count(alice.id, rooms))
    tg = time.time()
    out("GRANT bob member on root", alice.call("role.grant", {"node": root, "user": bob.id, "role": "member"})[0])
    b.wait_for(lambda: count(bob.id, rooms).startswith("invite|200") or "invite|200" in count(bob.id, rooms), 900, 3)
    out("BOB (member on root)", {"memberships": count(bob.id, rooms), "seconds": round(time.time() - tg, 1)})
    tg = time.time()
    out("GRANT carla guest on team 0", alice.call("role.grant", {"node": teams[0], "user": carla.id, "role": "guest"})[0])
    time.sleep(30)
    out("CARLA (guest on Equipe 00: 1 team + 19 projects)", {"memberships": count(carla.id, rooms), "seconds": round(time.time() - tg, 1)})
    # what an owner of the root sees in a client: invitations to accept (Bob's sync, count only)
    s, sync = bob.mx("GET", "/sync?timeout=0&filter=" + "%7B%22room%22%3A%7B%22timeline%22%3A%7B%22limit%22%3A0%7D%7D%7D")
    out("BOB sync: invited rooms", len((sync.get("rooms") or {}).get("invite", {})))
    tr = time.time()
    out("REVOKE bob", alice.call("role.revoke", {"node": root, "user": bob.id})[0])
    b.wait_for(lambda: "invite" not in count(bob.id, rooms), 900, 3)
    out("BOB after revoke", {"memberships": count(bob.id, rooms), "seconds": round(time.time() - tr, 1)})
    out("ROOT", root)


if __name__ == "__main__":
    main()
