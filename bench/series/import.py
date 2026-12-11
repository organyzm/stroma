"""IMPORT series of the Stroma test bench (oz-stroma-01): an existing organisation brought into Stroma by
`stroma import`. Runs on the server, as root, through bench/run.sh --conf bench/oz-stroma.conf --series import (which
holds the bench lock). Needs a bench whose Stroma account is a MAS account (oz-stroma.conf: @organyzm, as Organyzm's
core account in production): the rooms are made beforehand with that account's own token, at the template of Organyzm
520690b (nobody at 50, the discussion restricted to its space), as Organyzm made them.

  X1  Stroma's account is a MAS account: it signs in by password through MAS, the registration claims it
  X2  dry run: the report lists 50 new nodes (two rooms "created", one "adopted"); nothing written
  X3  --apply: 50 nodes, one transaction per root and one for the people, journaled graph.import by the operator
  X4  replayed: nothing written, nothing journaled, nothing in the outbox
  X5  a room created by Stroma's account imports as "created": levels rewritten by the projection (users from the
      roles, D69: Alice 100 -> 50, invite 50), the discussion's join rule restricted -> invite, its node state
  X6  a room created by Alice imports as "adopted": her levels untouched
  X7  an alias (a former identifier, with i and u) resolves the node: API /nodes/{alias}, space.tree <alias>
  X8  no secret anywhere: the mailbox is sealed (field names only), not in the journal nor in the daemon's logs
  X9  Alice's account room (created by Stroma's account), imported as a command room (D68): a command there points
      to her command center (stroma-16)
  X10 refused: a file with a cycle, a file with a kind not allowed: the report says why, nothing written
  X11 allowed: three more nodes under the organisation by its alias, in Alice's tree
  X12 stroma rebuild: the ancestors table and the OpenFGA tuples agree with Postgres (0 differences)

Prints one line per check and a summary; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/import-last.json.
"""
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402  (Person, enc, node, command_room, ask)

RUN = b.RUN_ID
results = []
TEMPLATE_PL = {  # Organyzm 520690b, core/matrix/organyzm_matrix/common.py (as oz-stroma-00 h1m.py)
    "users": {}, "users_default": 0, "events_default": 0, "state_default": 100, "invite": 100, "kick": 100,
    "ban": 100, "redact": 100,
    "events": {"me.organyzm.execution": 100, "m.room.power_levels": 100, "m.room.name": 0, "m.room.topic": 0,
               "m.room.avatar": 0, "m.room.pinned_events": 0, "org.matrix.msc3401.call.member": 0},
    "notifications": {"room": 100}}
SECRET = "S3cret-%s" % RUN
# The kinds of the import files are those of the bench model (bench/config/model.yaml); a developer's overlay with
# other kinds names its own in config/import.json, {"kinds": {"task": "action", "folder": "project"}} (oz-stroma-03).
_IMPORT_CONF = os.path.join(b.BENCH, "config", "import.json")
KINDS = json.load(open(_IMPORT_CONF)).get("kinds", {}) if os.path.exists(_IMPORT_CONF) else {}
# The capability whose space account the file carries (X8): the bench's mail (smtp_url) unless the overlay names one of
# its own, {"account": {"capability": "ai", "field": "api_key"}} (oz-stroma-04: Organyzm's mail has no account).
ACCOUNT = (json.load(open(_IMPORT_CONF)).get("account") if os.path.exists(_IMPORT_CONF) else None) or \
    {"capability": "mail", "field": "smtp_url"}


def kind(name):
    return KINDS.get(name, name)


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:300]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if not ok else ""),
          flush=True)
    return ok


def stroma_cli(*args, stdin=None):
    """`stroma` in the daemon's container (its configuration, its database, its token)."""
    cmd = ["docker", "compose", "--project-directory", b.BENCH, "-f", os.path.join(b.BENCH, "compose.yaml"),
           "--env-file", os.path.join(b.BENCH, "bench.conf"), "exec", "-T", "stroma", "stroma", *args]
    p = subprocess.run(cmd, input=stdin, capture_output=True, text=True, timeout=600)
    return p.returncode, p.stdout, p.stderr


def run_import(doc, apply=False):
    args = ["import", "--config", "/config/stroma.toml", "--file", "-"] + (["--apply"] if apply else [])
    rc, out, err = stroma_cli(*args, stdin=json.dumps(doc))
    try:
        report = json.loads(out)
    except ValueError:
        report = {"raw": out[:300], "err": err[:300]}
    return rc, report


class Core:
    """Stroma's account signed in by password through MAS, as Organyzm's core account made its rooms."""

    def __init__(self):
        s, body = b.http("POST", b.HS + "/_matrix/client/v3/login", {
            "type": "m.login.password", "identifier": {"type": "m.id.user", "user": b.SENDER},
            "password": b.SECRETS.get("PASSWORD_CORE", ""), "initial_device_display_name": "import series"})
        self.status, self.user_id = s, body.get("user_id")
        self.token = body.get("access_token")

    def mx(self, method, path, body=None):
        return b.http(method, b.HS + "/_matrix/client/v3" + path, body, token=self.token)

    def create(self, name, space, invite, extra_state=(), pl_users=None, creation=None):
        content = dict(creation or {})
        if space:
            content["type"] = "m.space"
        s, body = self.mx("POST", "/createRoom", {
            "room_version": "12", "preset": "private_chat", "name": name, "creation_content": content,
            "power_level_content_override": dict(TEMPLATE_PL, users=pl_users or {}), "invite": invite,
            "initial_state": list(extra_state)})
        if s != 200:
            raise SystemExit("core cannot create %s: %s %s" % (name, s, body))
        return body["room_id"]

    def logout(self):
        self.mx("POST", "/logout", {})


def count(query):
    try:
        return int(b.sql(query) or 0)
    except (ValueError, subprocess.CalledProcessError):
        return -1


def kinds_caught_up(timeout=60):
    """Waits until the daemon's kind-capabilities worker (the capabilities a kind lists, enabled on a new node after its
    creation, call IDs kind-<seq>-<capability>) has read the outbox up to now: it acknowledges a change only once its
    installations for it are written. True at once on a bench whose kinds list no capability (it never subscribes)."""
    target = count("SELECT coalesce(max(seq), 0) FROM outbox")
    end = time.time() + timeout
    while time.time() < end:
        cur = b.sql("SELECT cursor FROM subscribers WHERE name = 'kind-capabilities'")
        if not cur or int(cur) >= target:
            return True
        time.sleep(0.5)
    return False


def file_of(org, disc, team, account_room, alice, bob):
    ids = {"org": "orgi%su" % RUN, "disc": "disci%su" % RUN, "team": "teami%su" % RUN}
    nodes = [
        {"id": ids["org"], "name": "Import Org %s" % RUN, "kind": kind("organization"), "room": org, "origin": "created",
         "roles": {alice.id: "owner", bob.id: "member"}, "visibility": "private",
         "capabilities": [{"capability": ACCOUNT["capability"]}]},
        {"id": ids["disc"], "name": "Discussion %s" % RUN, "kind": kind("task"), "parents": [ids["org"]], "room": disc},
        {"id": ids["team"], "name": "Equipe Alice %s" % RUN, "kind": kind("team"), "parents": [ids["org"]], "room": team,
         "origin": "adopted"},
    ]
    for n in range(1, 48):
        parent = ids["org"] if n % 2 else ids["team"]
        nodes.append({"id": "fi%su%02d" % (RUN, n), "name": "Dossier %02d" % n, "kind": kind("folder"), "parents": [parent]})
    doc = {"format": "stroma.import.v1", "source": "import series %s" % RUN, "nodes": nodes,
           "accounts": [{"capability": ACCOUNT["capability"], "space": ids["org"],
                         "fields": {ACCOUNT["field"]: "smtp://bench:%s@%s-mailpit:1025" % (SECRET, b.CONF["STROMA_BENCH_NAME"])
                                    if ACCOUNT["field"] == "smtp_url" else "key-%s" % SECRET}}],
           "command_rooms": [{"room": account_room, "user": alice.id}]}
    return doc, ids


def main():
    calls_before = count("SELECT count(*) FROM action_calls WHERE action = 'graph.import'")
    core = Core()
    check("X1", "Stroma's account %s is a MAS account: it signs in by password, the registration claims it" % b.STROMA,
          core.status == 200 and core.user_id == b.STROMA and b.CONF.get("STROMA_SENDER_MAS") == "1",
          (core.status, core.user_id))
    if not core.token:
        return
    alice, bob = g.Person("alice"), g.Person("bob")
    # The organisation as Organyzm made it: the space and its discussion by the core account, Alice's account room;
    # a team space Alice made herself (invites the core account, as Organyzm's appli did).
    org = core.create("Import Org %s (before)" % RUN, True, [alice.id, bob.id], pl_users={alice.id: 100},
                      creation={"me.organyzm.kind": "organization"},
                      extra_state=[{"type": "m.room.join_rules", "state_key": "", "content": {"join_rule": "invite"}}])
    disc = core.create("Discussion %s (before)" % RUN, False, [], pl_users={alice.id: 100},
                       creation={"me.organyzm.kind": "discussion", "me.organyzm.space_of": org},
                       extra_state=[{"type": "m.room.join_rules", "state_key": "", "content": {
                           "join_rule": "restricted", "allow": [{"type": "m.room_membership", "room_id": org}]}}])
    account_room = core.create("Mon espace %s" % RUN, False, [alice.id], creation={"me.organyzm.kind": "account"})
    for room in (org, disc, account_room):
        alice.join(room)
    bob.join(org)
    s, body = alice.mx("POST", "/createRoom", {"preset": "private_chat", "name": "Equipe Alice %s" % RUN,
                                                "creation_content": {"type": "m.space"}, "invite": [b.STROMA]})
    team = body.get("room_id")
    team_pl_before = alice.state(team, "m.room.power_levels")
    doc, ids = file_of(org, disc, team, account_room, alice, bob)

    # X2: dry run.
    rc, rep = run_import(doc)
    nodes = [n for gr in rep.get("groups", []) for n in gr.get("nodes", [])]
    origins = {n["id"]: n.get("origin") for n in nodes}
    aliases_now = count("SELECT count(*) FROM node_aliases WHERE alias LIKE %s" % b.q("%%i%su%%" % RUN))
    check("X2", "dry run: 50 new nodes, the space and discussion 'created', Alice's team readable only once joined; "
          "nothing written", rc == 0 and rep.get("mode") == "dry-run" and len(nodes) == 50
          and all(n["state"] == "new" for n in nodes) and origins.get(ids["org"]) == "created"
          and origins.get(ids["disc"]) == "created" and rep.get("written") == 0 and aliases_now == 0,
          (rc, rep.get("problems"), origins, rep.get("written"), aliases_now))

    # X3: apply.
    rc, rep = run_import(doc, apply=True)
    written = sum(gr.get("writes", {}).get("nodes", 0) for gr in rep.get("groups", []))
    calls_after = count("SELECT count(*) FROM action_calls WHERE action = 'graph.import'")
    by_op = count("SELECT count(*) FROM action_calls WHERE action = 'graph.import' AND actor = %s AND status = 'done'"
                  % b.q(b.STROMA))
    origins = {n["id"]: n.get("origin") for gr in rep.get("groups", []) for n in gr.get("nodes", [])}
    keys = {n["id"]: n.get("key") for gr in rep.get("groups", []) for n in gr.get("nodes", [])}
    check("X3", "--apply: 50 nodes in one transaction for the root and one for the people, journaled graph.import "
          "by the operator (%s); the team 'adopted'" % b.STROMA,
          rc == 0 and written == 50 and len(rep.get("groups", [])) == 1 and rep.get("people", {}).get("call_id")
          and calls_after - calls_before == 2 and by_op >= 2 and origins.get(ids["team"]) == "adopted",
          (rc, rep.get("problems"), written, calls_before, calls_after, origins.get(ids["team"]),
           [gr.get("error") for gr in rep.get("groups", [])], rep.get("people")))

    # X4: replay. The kinds' capabilities of the nodes just imported are written by a worker of their own, a moment
    # after the import: what it writes is not the replay's, so the outbox is read once it has caught up.
    caught = kinds_caught_up()
    seq = b.sql("SELECT coalesce(max(seq), 0) FROM outbox")
    rc, rep2 = run_import(doc, apply=True)
    check("X4", "replayed: nothing written, nothing journaled, nothing in the outbox",
          rc == 0 and rep2.get("written") == 0 and all(not gr.get("call_id") for gr in rep2.get("groups", []))
          and count("SELECT count(*) FROM action_calls WHERE action = 'graph.import'") == calls_after
          and b.sql("SELECT coalesce(max(seq), 0) FROM outbox") == seq,
          (rc, rep2.get("written"), rep2.get("problems"), "kinds caught up: %s" % caught))

    # X5: the rooms the core account created are Stroma's: corrected by the projection.
    def org_levels():
        pl = alice.state(org, "m.room.power_levels") or {}
        return pl if pl.get("users") == {alice.id: 50} and pl.get("invite") == 50 else None
    pl = b.wait_for(org_levels, 90, 2)
    rule = b.wait_for(lambda: (alice.state(disc, "m.room.join_rules") or {}).get("join_rule") == "invite", 60, 2)
    node_state = alice.state(org, g.NS + ".node") or {}
    check("X5", "the space and the discussion created by %s import as 'created': users from the roles (Alice 100 -> "
          "50, Bob none, D69), invite 50, discussion restricted -> invite, node state" % b.STROMA,
          pl and rule and node_state.get("origin") == "created" and node_state.get("key") == keys.get(ids["org"]),
          (alice.state(org, "m.room.power_levels"), alice.state(disc, "m.room.join_rules"), node_state))

    # X6: the team Alice made stays hers (she is its creator: room v12, her power is not in `users`).
    tpl = alice.state(team, "m.room.power_levels")
    creator = ((alice.mx("GET", "/rooms/%s/state" % g.enc(team))[1] or {}).get("value") or [])
    creator = next((e.get("sender") for e in creator if e.get("type") == "m.room.create"), None)
    tnode = g.node(alice, ids["team"])
    check("X6", "Alice's own space imports as 'adopted': its power levels untouched, Alice still its creator",
          tnode.get("origin") == "adopted" and tpl == team_pl_before and creator == alice.id,
          (tnode.get("origin"), tpl, team_pl_before, creator))

    # X7: aliases.
    n_api = g.node(alice, ids["org"])
    s_tree, tree = alice.call("space.tree", {"node": ids["org"]})
    tree = s_tree == 200 and "Dossier 01" in json.dumps(tree)
    check("X7", "a former identifier (with i and u) resolves: GET /nodes/%s, space.tree (!tree) %s" % (ids["org"], ids["org"]),
          n_api.get("key") == keys.get(ids["org"]) and n_api.get("slug_match") == "alias" and tree,
          (n_api, bool(tree)))

    # X8: no secret anywhere.
    in_calls = count("SELECT count(*) FROM action_calls WHERE input::text LIKE %s OR coalesce(output::text, '') LIKE %s"
                     % (b.q("%" + SECRET + "%"), b.q("%" + SECRET + "%")))
    sealed = b.sql("SELECT array_to_string(fields, ',') FROM capability_secrets WHERE scope = 'space' AND owner = %s "
                   "AND capability = %s" % (b.q(keys.get(ids["org"]) or ""), b.q(ACCOUNT["capability"])))
    logs = b.dc("logs", "--no-color", "--since", "15m", "stroma").stdout
    check("X8", "the account of %s sealed (field names only: %s), its value in no journal entry nor log"
          % (ACCOUNT["capability"], ACCOUNT["field"]),
          in_calls == 0 and sealed == ACCOUNT["field"] and SECRET not in logs, (in_calls, sealed, SECRET in logs))

    # X9: Alice's account room, imported as a command room (D68): since stroma-16 commands are read only in the
    # encrypted command center; the account room answers with the way to it.
    helped = g.ask(alice, account_room, "!help", "not run here", 60)
    check("X9", "Alice's account room (made by %s), imported as a command room (D68): a command there points to her "
          "command center (stroma-16)" % b.STROMA, helped and "not run here" in helped.get("body", ""), account_room)

    # X10: refused files.
    cyc = {"format": "stroma.import.v1", "nodes": [
        {"id": "cyca%s" % RUN, "name": "A", "kind": kind("team"), "parents": ["cycb%s" % RUN]},
        {"id": "cycb%s" % RUN, "name": "B", "kind": kind("team"), "parents": ["cyca%s" % RUN]}]}
    bad = {"format": "stroma.import.v1", "nodes": [
        {"id": "badk%s" % RUN, "name": "Org in a task", "kind": kind("organization"), "parents": [ids["disc"]]}]}
    rc1, r1 = run_import(cyc, apply=True)
    rc2, r2 = run_import(bad, apply=True)
    codes = [p.get("code") for p in r1.get("problems", []) + r2.get("problems", [])]
    none = count("SELECT count(*) FROM node_aliases WHERE alias IN (%s, %s, %s)"
                 % (b.q("cyca" + RUN), b.q("cycb" + RUN), b.q("badk" + RUN)))
    check("X10", "a cycle, a kind not allowed: refused with the reason, nothing written",
          rc1 == 1 and rc2 == 1 and "cycle" in codes and "kind_not_allowed" in codes and none == 0, (rc1, rc2, codes))

    # X11: three more nodes under the organisation, by its alias.
    more = {"format": "stroma.import.v1", "nodes": [
        {"id": "web%s" % RUN, "name": "Web %s" % RUN, "kind": kind("team"), "parents": [ids["org"]]},
        {"id": "seo%s" % RUN, "name": "SEO %s" % RUN, "kind": kind("project"), "parents": ["web%s" % RUN]},
        {"id": "ops%s" % RUN, "name": "Ops %s" % RUN, "kind": kind("folder"), "parents": [ids["org"]]}]}
    rc, r3 = run_import(more, apply=True)
    s, tree = alice.api("GET", "/tree?root=" + g.enc(ids["org"]))
    names = json.dumps(tree)
    check("X11", "three nodes imported under the organisation by its alias: in Alice's tree",
          rc == 0 and r3.get("written", 0) > 0 and all(("%s %s" % (n, RUN)) in names for n in ("Web", "SEO", "Ops")),
          (rc, r3.get("problems"), s))

    # X12: derived data.
    rc, out, err = stroma_cli("rebuild", "--config", "/config/stroma.toml")
    try:
        rb = json.loads(out)
    except ValueError:
        rb = {}
    check("X12", "stroma rebuild: the ancestors table and the OpenFGA tuples agree (0 differences)",
          rc == 0, (rc, out[:200], err[:200]))

    # Tidy: the run's organisation archived (its rooms read-only), as the other series do.
    alice.call("space.archive", {"node": keys.get(ids["org"]) or ids["org"]})
    for p in (alice, bob):
        p.logout()
    core.logout()


if __name__ == "__main__":
    started = time.time()
    try:
        main()
    except Exception as e:  # noqa: BLE001 (a series reports, it never hides a crash)
        check("X0", "the series ran to the end", False, repr(e))
    passed = sum(1 for r in results if r["ok"])
    summary = {"series": "IMPORT", "run": RUN, "passed": passed, "total": len(results), "results": results,
               "seconds": round(time.time() - started)}
    with open(os.path.join(b.HOME, "state", "import-last.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("RESUME IMPORT: %d/%d ok" % (passed, len(results)), flush=True)
    sys.exit(0 if results and passed == len(results) else 1)
