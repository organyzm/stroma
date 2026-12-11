#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""GRAPH series of the Stroma test bench (stroma-03). Runs on the server, as root, through bench/run.sh --series graph
(which holds the bench lock). Standard library only; helpers shared with bench.py.

  G1  nodes without a room: a folder never gets one, deliverables and tasks only when opened
  G2  rooms hang under the nearest space that has a room (m.space.child / m.space.parent)
  G3  "Open" a task: its room appears under its project
  G4  a branch of 1,000+ nodes moved in one transaction: room IDs unchanged, links and join rules right
  G5  a cycle is refused, also by two crossed moves at the same time
  G6  in a room created by @stroma, Alice cannot write structure from a client
  G7  an adopted room: a hand-made difference is corrected, a stray child is reported
  G8  archive: rooms read-only; restore: writable
  G9  Bob (no role): a command in the clear is not run (pointed to his command center); refused through the API
  G10 @stroma joins a direct message by itself and points to the command center; the Tree widget is in the rooms
  G11 daemon cut, then back: spaces made just before get one room each (the projection resumes at its cursor),
      messages sent meanwhile are handled once
  G12 everything is an action (stroma-15): action.list (main, expert) from the catalog, space.create, reading
      (space.view)
      not journaled when it goes through, the catalog's commands and categories in GET /actions, a package (zip) added
      with action.create and launched by its !command; a package with code refused; capability.enable still accepted

Prints one line per check and a summary; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/graph-last.json.
"""
import io
import json
import os
import sys
import threading
import time
import urllib.parse
import urllib.request
import zipfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402  (helpers: http, dc, sql, q, wait_for, constants)

API = b.DAEMON + "/_stroma/v0"            # loopback, for the heavy calls
PUBLIC = "https://stroma.%s" % b.DOMAIN   # through Traefik, as a browser
NS = b.http("GET", b.DAEMON + "/healthz")[1].get("event_ns", "")  # EVENT_NS, as the daemon says
RUN = b.RUN_ID
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:300]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if not ok else ""),
          flush=True)
    return ok


def enc(s):
    return urllib.parse.quote(s, safe="")


class Person:
    def __init__(self, user):
        self.user = user
        self.id = "@%s:%s" % (user, b.DOMAIN)
        s, body = b.http("POST", b.HS + "/_matrix/client/v3/login", {
            "type": "m.login.password", "identifier": {"type": "m.id.user", "user": user},
            "password": b.password(user), "initial_device_display_name": "stroma graph series"})
        if s != 200:
            raise SystemExit("%s cannot sign in: %s %s" % (user, s, body))
        self.token = body["access_token"]
        self.sign_in_stroma()

    def sign_in_stroma(self):
        """A Stroma session from an OpenID token (sessions live in the daemon's memory: again after a restart)."""
        s, openid = self.mx("POST", "/user/%s/openid/request_token" % enc(self.id), {})
        s, body = b.http("POST", API + "/login/openid", openid)
        self.session = body.get("token")

    def mx(self, method, path, body=None):
        return b.http(method, b.HS + "/_matrix/client/v3" + path, body, token=self.token)

    def api(self, method, path, body=None, public=False):
        return b.http(method, (PUBLIC + "/_stroma/v0" if public else API) + path, body, token=self.session, timeout=120)

    def call(self, action, body):
        return self.api("POST", "/actions/" + action, body)

    def state(self, room, etype, key=""):
        s, body = self.mx("GET", "/rooms/%s/state/%s/%s" % (enc(room), enc(etype), enc(key)))
        return body if s == 200 else None

    def put_state(self, room, etype, key, content):
        return self.mx("PUT", "/rooms/%s/state/%s/%s" % (enc(room), enc(etype), enc(key)), content)[0]

    def join(self, room):
        return self.mx("POST", "/join/" + enc(room), {})[0] == 200

    def send(self, room, text):
        return self.mx("PUT", "/rooms/%s/send/m.room.message/%s" % (enc(room), "g%s%f" % (RUN, time.time())),
                       {"msgtype": "m.text", "body": text})[0]

    def notices(self, room):
        s, body = self.mx("GET", "/rooms/%s/messages?dir=b&limit=50" % enc(room))
        return [e for e in body.get("chunk", []) if e.get("sender") == b.STROMA and e.get("type") == "m.room.message"]

    def logout(self):
        self.mx("POST", "/logout", {})


def synapse_rooms_named(name):
    out = b.dc("exec", "-T", "postgres", "psql", "-U", "bench", "-d", "synapse", "-At", "-c",
               "SELECT count(*) FROM room_stats_state WHERE name = %s" % b.q(name))
    return out.stdout.strip()


def node(person, ref):
    s, body = person.api("GET", "/nodes/" + ref)
    return body if s == 200 else {}


def create(person, name, kind, parent=None):
    body = {"name": name, "kind": kind}
    if parent:
        body["parent"] = parent
    s, out = person.call("space.create", body)
    if s != 200:
        raise RuntimeError("create %s: %s %s" % (name, s, out))
    return out["node"]


def room_of(person, ref, timeout=60):
    got = b.wait_for(lambda: node(person, ref).get("room_id"), timeout, 0.5)
    return got


def accept(person, room, timeout=30):
    """Waits for the invite @stroma sends, then joins."""
    def invited():
        return (person.state(room, "m.room.member", person.id) or {}).get("membership") in ("invite", "join") \
            or person.join(room)
    b.wait_for(invited, timeout, 0.5)
    return person.join(room)


def live_link(person, room, etype, key):
    content = person.state(room, etype, key) or {}
    return bool(content.get("via"))


def command_room(person):
    """The person's command room (created once, reused by later runs)."""
    rows = b.sql("SELECT room_id FROM command_rooms WHERE user_id = %s ORDER BY created_at" % b.q(person.id))
    for room in rows.split():
        if person.join(room) and (person.state(room, "m.room.member", b.STROMA) or {}).get("membership") == "join":
            return room
    s, body = person.mx("POST", "/createRoom", {"preset": "trusted_private_chat", "is_direct": True,
                                                 "invite": [b.STROMA], "name": "Stroma"})
    room = body.get("room_id")
    person.mx("PUT", "/user/%s/account_data/m.direct" % enc(person.id), {b.STROMA: [room]})
    b.wait_for(lambda: (person.state(room, "m.room.member", b.STROMA) or {}).get("membership") == "join", 30, 0.5)
    return room


def ask(person, room, text, contains, timeout=60):
    before = {e["event_id"] for e in person.notices(room)}
    person.send(room, text)

    def answer():
        for e in person.notices(room):
            body = e.get("content", {}).get("body", "")
            if e["event_id"] not in before and contains in body:
                return e["content"]
        return None
    return b.wait_for(answer, timeout, 1)


def main():
    alice, bob = Person("alice"), Person("bob")
    people = [alice, bob]
    joined = []
    roots = []
    try:
        check("G0", "Alice and Bob sign in to Stroma with an OpenID token checked against their homeserver",
              alice.session and bob.session)
        s, _ = b.http("GET", API + "/tree")
        check("G0b", "the API refuses a call without a session (401)", s == 401, s)

        # G1-G3: Acme > Clients (folder) > Dupont (project) > Maquettes (deliverable) > Corriger le header (task)
        acme = create(alice, "Acme %s" % RUN, "organization")
        roots.append(acme)
        acme_room = room_of(alice, acme)
        accept(alice, acme_room)
        joined.append(acme_room)
        clients = create(alice, "Clients", "folder", acme)
        dupont = create(alice, "Dupont", "project", clients)
        dupont_room = room_of(alice, dupont)
        accept(alice, dupont_room)
        joined.append(dupont_room)
        maquettes = create(alice, "Maquettes", "deliverable", dupont)
        header = create(alice, "Corriger le header", "task", maquettes)
        time.sleep(2)
        rooms = {k: node(alice, k).get("room_id") for k in (acme, clients, dupont, maquettes, header)}
        check("G1", "only Acme and Dupont have a room (folder: never; deliverable, task: when opened)",
              rooms[acme] and rooms[dupont] and not rooms[clients] and not rooms[maquettes] and not rooms[header],
              rooms)
        check("G2", "Dupont's room hangs under Acme, the nearest space with a room",
              b.wait_for(lambda: live_link(alice, acme_room, "m.space.child", dupont_room)
                         and live_link(alice, dupont_room, "m.space.parent", acme_room), 30, 1))
        s, out = alice.call("space.hydrate", {"node": header})
        header_room = room_of(alice, header) if s == 200 else None
        if header_room:
            accept(alice, header_room)  # to read its state
        ok = header_room and b.wait_for(lambda: live_link(alice, dupont_room, "m.space.child", header_room)
                                        and live_link(alice, header_room, "m.space.parent", dupont_room), 30, 1)
        check("G3", "Open the task: its room appears under Dupont", ok, (s, out.get("code"), header_room))
        if header_room:
            joined.append(header_room)

        # G4: a branch of 1,000+ nodes, some with rooms, moved from Acme to Beta
        beta = create(alice, "Beta %s" % RUN, "organization")
        roots.append(beta)
        beta_room = room_of(alice, beta)
        accept(alice, beta_room)
        joined.append(beta_room)
        lot = create(alice, "Lot", "folder", clients)
        projects = [create(alice, "Projet %d" % i, "project", lot) for i in range(3)]
        project_rooms = [room_of(alice, p) for p in projects]
        for r in project_rooms:
            accept(alice, r)
            joined.append(r)
        count = 1 + len(projects)
        opened = None
        for p in projects:
            for d in range(3):
                deliverable = create(alice, "Livrable %d" % d, "deliverable", p)
                count += 1
                for t in range(110):
                    task = create(alice, "Tâche %d" % t, "task", deliverable)
                    count += 1
                    if opened is None:
                        opened = task
        alice.call("space.hydrate", {"node": opened})
        task_room = room_of(alice, opened)
        accept(alice, task_room)
        joined.append(task_room)
        b.wait_for(lambda: live_link(alice, project_rooms[0], "m.space.child", task_room), 30, 1)
        before = {k: node(alice, k).get("room_id") for k in projects + [opened]}
        started = time.time()
        s, out = alice.call("space.move", {"node": lot, "to": beta})
        took = time.time() - started
        call_id = out.get("call_id", "")
        moved = b.sql("SELECT count(*) || '/' || COALESCE(max((change->'event'->>'subtree')::int), -1) FROM outbox "
                      "WHERE change->>'call_id' = %s" % b.q(call_id))
        check("G4a", "move of %d nodes: one call, one change (%.2f s)" % (count, took),
              s == 200 and moved == "1/%d" % (count - 1), (s, out.get("code"), moved))
        after = {k: node(alice, k).get("room_id") for k in projects + [opened]}
        check("G4b", "no room ID changed", before == after and all(before.values()), (before, after))

        def links_ok():
            return all(live_link(alice, beta_room, "m.space.child", r) and not live_link(alice, acme_room, "m.space.child", r)
                       and live_link(alice, r, "m.space.parent", beta_room) and not live_link(alice, r, "m.space.parent", acme_room)
                       for r in project_rooms)
        check("G4c", "the moved rooms hang under Beta, not under Acme any more", b.wait_for(links_ok, 120, 2))
        check("G4d", "rooms below a moved space keep their links; join rules stay invite",
              live_link(alice, project_rooms[0], "m.space.child", task_room)
              and all((alice.state(r, "m.room.join_rules") or {}).get("join_rule") == "invite" for r in project_rooms + [task_room]))

        # G5: cycles
        s, out = alice.call("space.move", {"node": clients, "to": header})
        check("G5a", "Clients under its own task: refused as a cycle", s == 409 and out.get("code") == "cycle", (s, out))
        x1, x2 = create(alice, "X1", "folder", beta), create(alice, "X2", "folder", beta)
        answers = []
        threads = [threading.Thread(target=lambda a, c: answers.append(alice.call("space.move", {"node": a, "to": c})[0]),
                                    args=pair) for pair in ((x1, x2), (x2, x1))]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        check("G5b", "two crossed moves at the same time: exactly one passes", sorted(answers) == [200, 409], answers)

        # G6: structure is @stroma's in the rooms it created
        refused = [alice.put_state(acme_room, t, k, c) for t, k, c in (
            ("m.space.child", "!fake:" + b.DOMAIN, {"via": [b.DOMAIN]}), (NS + ".node", "", {"key": "pirate"}),
            ("m.room.power_levels", "", {"users": {alice.id: 100}}), ("m.room.join_rules", "", {"join_rule": "public"}))]
        check("G6", "Alice cannot write m.space.child, %s.node, power levels or join rules in Acme" % NS,
              refused == [403] * 4, refused)

        # G9-G10: commands (stroma-16: read only in the encrypted command center; the REQUESTS series drives it)
        dm_alice = command_room(alice)
        check("G10a", "@stroma joins Alice's direct message by itself", dm_alice, dm_alice)
        reply = ask(alice, dm_alice, "!tree", "not run here") if dm_alice else None
        s_t, tree_api = alice.api("GET", "/tree?limit=2000")
        check("G10b", "!tree in the clear direct message is not run: the answer links to her command center; the tree "
              "is read through the API (or in the command center)",
              reply and "not run here" in reply.get("body", "") and "https://matrix.to/#/!" in reply.get("formatted_body", "")
              and s_t == 200 and any(n.get("name") == "Acme %s" % RUN for n in tree_api.get("nodes", [])), reply)
        widget = alice.state(acme_room, "im.vector.modular.widgets", "stroma-tree") or {}
        url = widget.get("url", "")
        s, _ = b.http("GET", url.split("?")[0]) if url else (0, None)
        check("G10c", "the Tree widget is in Acme's room and served through Traefik",
              url.startswith(PUBLIC + "/_stroma/v0/widgets/tree/") and s == 200, (url, s))
        dm_bob = command_room(bob)
        reply = ask(bob, dm_bob, "!move %s sous %s" % (dupont, beta), "not run here") if dm_bob else None
        body = (reply or {}).get("body", "")
        s, out = bob.call("space.move", {"node": dupont, "to": beta})
        journal = b.sql("SELECT count(*) FROM action_calls WHERE actor = %s AND status = 'refused' AND action = 'space.move'"
                        % b.q(bob.id))
        check("G9a", "Bob (no role) writes !move to @stroma in the clear: not run, pointed to his command center",
              "not run here" in body, body)
        check("G9b", "through the API: refused (403) with the reason, and journaled",
              s == 403 and out.get("code") == "refused" and "no role" in json.dumps(out) and int(journal or 0) >= 1,
              (s, out, journal))

        # G12: everything is an action (stroma-15); reads are actions too, through the API here
        s_hm, hm = alice.call("action.list", {})
        s_he, he = alice.call("action.list", {"category": "expert"})
        cmds = lambda o: [a.get("command") for a in (o.get("output") or {}).get("actions", [])]  # noqa: E731
        check("G12a", "action.list (!help) gives the main actions by their command (create, tree, help); expert adds kind",
              s_hm == 200 and "create" in cmds(hm) and "tree" in cmds(hm) and "kind" not in cmds(hm) and "kind" in cmds(he),
              (cmds(hm)[:20], cmds(he)[:30]))
        s_m, made = alice.call("space.create", {"kind": "project", "name": "Cmd %s" % RUN, "parent": acme})
        s_v, viewed = alice.call("space.view", {"node": acme})
        reads = b.sql("SELECT count(*) FROM action_calls WHERE action IN ('space.view', 'space.list', 'space.tree', "
                      "'action.list') AND status = 'done'")
        check("G12b", "space.create runs; space.view answers the space; reads that go through are not journaled",
              s_m == 200 and s_v == 200 and (viewed.get("output") or {}).get("name") == "Acme %s" % RUN and reads == "0",
              (made, viewed, reads))
        s, cat = alice.api("GET", "/actions")
        acts = {a["name"]: a for a in cat.get("actions", [])}
        check("G12c", "GET /actions: each action's command and category (create/main, kind/expert, accept/internal), "
              "action.enable formerly capability.enable",
              acts.get("space.create", {}).get("command") == "create" and acts["space.create"].get("category") == "main"
              and acts.get("space.set_kind", {}).get("category") == "expert"
              and acts.get("member.accept", {}).get("category") == "internal"
              and "capability.enable" in acts.get("action.enable", {}).get("former_names", []),
              {k: acts.get(k, {}).get("category") for k in ("space.create", "space.set_kind", "member.accept")})

        def package(files):
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w") as z:
                for name, text in files.items():
                    z.writestr(name, text)
            return buf.getvalue()

        def upload(person, data):
            req = urllib.request.Request(API + "/action-packages", data=data, method="POST",
                                         headers={"Content-Type": "application/zip", "Authorization": "Bearer " + person.session})
            try:
                with urllib.request.urlopen(req, timeout=30) as res:
                    return res.status, json.loads(res.read())
            except urllib.error.HTTPError as err:
                return err.code, json.loads(err.read() or b"{}")

        manifest = ("id = \"bench.kickoff_%s\"\ncommand = \"kickoff-%s\"\ncategory = \"main\"\n"
                    "summary = \"A kick-off item.\"\nexecutor = \"actions\"\nargs = [\"node\"]\ndepends_on = [\"space.create\"]\n"
                    "[input]\nnode = \"node:contribute\"\n[[steps]]\naction = \"space.create\"\n"
                    "input = { kind = \"task\", name = \"Kick-off %s\", parent = \"{{input.node}}\" }\n") % (RUN, RUN, RUN)
        su, up = upload(alice, package({"action.toml": manifest}))
        sc, created = alice.call("action.create", {"node": acme, "upload": up.get("upload", "")})
        kicked = alice.call("bench.kickoff_%s" % RUN, {"node": dupont})
        made = b.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q("Kick-off %s" % RUN))
        steps = b.sql("SELECT count(*) FROM action_calls c JOIN action_calls p ON c.parent_call = p.call_id "
                      "WHERE p.action = %s AND c.action = 'space.create'" % b.q("bench.kickoff_%s" % RUN))
        check("G12d", "a package (zip of an action's folder) added with action.create, then launched: its step "
              "runs as Alice, journaled under it",
              su == 201 and sc == 200 and made == "1" and steps == "1", (su, up, sc, created, kicked, made, steps))
        sb, bad = upload(alice, package({"action.toml": manifest.replace("kickoff_", "other_").replace("kickoff-", "other-"),
                                         "run.sh": "#!/bin/sh\necho pwned\n"}))
        sd, denied = bob.call("action.create", {"node": acme, "upload": up.get("upload", "")})
        check("G12e", "a package with code is refused (400); Bob (no role) cannot add an action (403)",
              sb == 400 and "not allowed" in bad.get("error", "") and sd == 403, (sb, bad, sd, denied))
        s_old, by_old = alice.call("capability.enable", {"node": acme, "capability": "nope"})
        check("G12f", "capability.enable (the former name) still reaches action.enable",
              by_old.get("code") != "unknown_action", (s_old, by_old))
        alice.call("action.revoke", {"node": acme, "action": "bench.kickoff_%s" % RUN})

        # G7: an adopted space with a room below it
        s, legacy = alice.mx("POST", "/createRoom", {"name": "Legacy %s" % RUN, "creation_content": {"type": "m.space"},
                                                      "preset": "private_chat", "invite": [b.STROMA],
                                                      "power_level_content_override": {"users": {b.STROMA: 100}}})
        legacy = legacy.get("room_id")
        s, chat = alice.mx("POST", "/createRoom", {"name": "Legacy chat", "preset": "private_chat", "invite": [b.STROMA],
                                                    "power_level_content_override": {"users": {b.STROMA: 100}}})
        chat = chat.get("room_id")
        alice.put_state(legacy, "m.space.child", chat, {"via": [b.DOMAIN]})
        joined_both = b.wait_for(lambda: all((alice.state(r, "m.room.member", b.STROMA) or {}).get("membership") == "join"
                                             for r in (legacy, chat)), 30, 1)
        # !adopt walks a room and its children from the command center (stroma-16); here space.adopt, room by room.
        s_a1, a1 = alice.call("space.adopt", {"room": legacy, "kind": "organization", "name": "Legacy %s" % RUN})
        s_a2, a2 = alice.call("space.adopt", {"room": chat, "kind": "team", "name": "Legacy chat",
                                              "parent": a1.get("node")}) if s_a1 == 200 else (0, {})
        check("G7a", "@stroma joins invited rooms by itself; space.adopt brings the space and its room in",
              joined_both and s_a1 == 200 and s_a2 == 200, (joined_both, s_a1, a1, s_a2, a2))
        legacy_node = (b.sql("SELECT key FROM nodes WHERE room_id = %s" % b.q(legacy)) or "").strip()
        if legacy_node:
            roots.append(legacy_node)
        b.wait_for(lambda: alice.state(legacy, NS + ".node"), 30, 1)
        alice.put_state(legacy, NS + ".node", "", {"key": "pirate"})
        fixed = b.wait_for(lambda: (alice.state(legacy, NS + ".node") or {}).get("key") == legacy_node, 60, 1)
        found = b.sql("SELECT count(*) FROM reconcile_findings WHERE room_id = %s AND finding = 'node_state' AND outcome = 'fixed'"
                      % b.q(legacy))
        check("G7b", "Alice edits Stroma's state in her adopted space: corrected, and recorded",
              fixed and int(found or 0) >= 1, (fixed, found))
        s, stray = alice.mx("POST", "/createRoom", {"name": "Stray %s" % RUN, "preset": "private_chat"})
        stray = stray.get("room_id")
        alice.put_state(legacy, "m.space.child", stray, {"via": [b.DOMAIN]})
        reported = b.wait_for(lambda: b.sql("SELECT count(*) FROM reconcile_findings WHERE room_id = %s AND "
                                            "finding = 'space_child_unknown' AND outcome = 'reported' AND detail LIKE %s"
                                            % (b.q(legacy), b.q("%" + stray + "%"))) == "1", 60, 1)
        check("G7c", "a room she adds by hand that is not in the tree is reported (adopt it first)", reported)
        for r in (legacy, chat, stray):
            joined.append(r)

        # G8: archive and restore
        s1, _ = alice.call("space.archive", {"node": dupont})
        ro = b.wait_for(lambda: (alice.state(dupont_room, "m.room.power_levels") or {}).get("events_default") == 100
                        and (alice.state(header_room, "m.room.power_levels") or {}).get("events_default") == 100, 60, 1)
        blocked = alice.send(dupont_room, "still here?")
        check("G8a", "archive Dupont: its rooms and the rooms below are read-only", s1 == 200 and ro and blocked == 403,
              (s1, ro, blocked))
        s2, _ = alice.call("space.restore", {"node": dupont})
        rw = b.wait_for(lambda: (alice.state(dupont_room, "m.room.power_levels") or {}).get("events_default") == 0, 60, 1)
        check("G8b", "restore: writable again", s2 == 200 and rw and alice.send(dupont_room, "back") == 200)

        # G11: the daemon cut while spaces wait for their rooms and messages arrive
        names = ["Gamma %s %s" % (RUN, x) for x in "ab"]
        made = [alice.call("space.create", {"kind": "organization", "name": n})[0] for n in names]
        pointed = lambda: len([e for e in alice.notices(dm_alice)  # noqa: E731
                               if "not run here" in e.get("content", {}).get("body", "")])
        before = pointed()
        b.dc("stop", "--timeout", "10", "stroma")
        try:
            sent = [alice.send(dm_alice, "!tree %s" % x) for x in "ab"]
            time.sleep(3)
        finally:
            b.dc("start", "stroma")

        def created_once():
            counts = [b.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q(n)) for n in names]
            return counts == ["1", "1"]
        ok = made == [200, 200] and sent == [200, 200] and b.wait_for(created_once, 300, 2)
        check("G11a", "daemon cut: the spaces made just before exist once each; the messages sent meanwhile wait in the "
              "inbox", ok, [b.sql("SELECT count(*) FROM nodes WHERE name = %s" % b.q(n)) for n in names])
        for n in names:
            k = (b.sql("SELECT key FROM nodes WHERE name = %s" % b.q(n)) or "").strip()
            if k:
                roots.append(k)
                room = (b.sql("SELECT COALESCE(room_id, '') FROM nodes WHERE key = %s" % b.q(k)) or "").strip()
                if room:
                    joined.append(room)

        def settled():
            return b.sql("SELECT (SELECT cursor FROM subscribers WHERE name = 'projection') = (SELECT max(seq) FROM outbox) "
                         "AND NOT EXISTS (SELECT 1 FROM appservice_event WHERE processed_at IS NULL) "
                         "AND (SELECT count(*) FROM nodes WHERE name LIKE %s AND room_id IS NOT NULL) = 2"
                         % b.q("Gamma %s %%" % RUN)) == "t"
        ok = b.wait_for(settled, 120, 2)
        homeserver = [synapse_rooms_named(n) for n in names]
        check("G11b", "the projection resumes at its cursor; inbox empty; one room each on the homeserver",
              ok and homeserver == ["1", "1"], (ok, homeserver))
        b.wait_for(lambda: pointed() >= before + 2, 60, 2)
        time.sleep(3)
        after = pointed()
        check("G11c", "each message of the cut handled once after the restart (answered, never run in the clear)",
              after == before + 2, (before, after))
    finally:
        # Tidy for people testing by hand: the run's roots archived, Alice leaves the run's rooms.
        alice.sign_in_stroma()
        for r in roots:
            alice.call("space.archive", {"node": r})
        for r in set(joined):
            alice.mx("POST", "/rooms/%s/leave" % enc(r), {})
        for p in people:
            p.logout()

    passed = sum(1 for r in results if r["ok"])
    summary = {"series": "GRAPH", "run": RUN, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
               "passed": passed, "total": len(results), "results": results}
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "graph-last.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("GRAPH: %d/%d ok (run %s)" % (passed, len(results), RUN))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
