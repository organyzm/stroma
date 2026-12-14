#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""MODEL series of the Stroma test bench (oz-stroma-03): the tests of the bench's model, played on the live daemon.

The tests are bench/config/model.tests.yaml (laid there by a developer's overlay, bench/run.sh --overlay), the same
form as models/default.tests.yaml (tree, second_parents, roles, visibility, checks) plus what a real daemon needs and
allows: `kinds` (the kind of each node, from the deployed model), `criteria` on checks (a name to count them by) and
`actions` (calls through the write path, with the status expected: 200 done, 202 held, 403 refused by the model,
404 not visible, 409 refused by a kind's rule, or a list of them; `error` a part of the answer, `code` its code; `then`:
checks of the asker on the node the action answered, [{permission, allowed, reason?}], e.g. the creator's role on a new
space). People are the bench's
accounts: `@bob:acme.example` is Bob of this bench (the server part is replaced by the bench's domain). Node names
get the run's suffix; in an action's input `$name` stands for that node.

  M0  the tests file names the model the daemon runs (bench/config/model.yaml)
  M1  the tree built through the API by the owners of its roots, with its kinds, second parents, roles, visibility
  M2  the tuples writer caught up: `stroma authz compare` finds 0 differences between Postgres and OpenFGA
  M3  every check, evaluated from Postgres (GET /can, with the reason), answers as the file says
  M4  every check, asked of OpenFGA itself (the compiled model and the tuples), answers as the file says
  M5  every action of the file answers with the status expected
  then one line per criterion: its checks (Postgres and OpenFGA) and actions.

Runs on the server, as root, through bench/run.sh --series model (which holds the bench lock). Prints one line per
check, then RESUME; exit 0 only when every check passes. Result in <STROMA_BENCH_HOME>/state/model-last.json. The
run's roots are archived at the end when their kind allows it (the others stay, named with the run's suffix).
"""
import json
import os
import re
import sys
import time
import urllib.request

import yaml

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402  (Person, create, enc, node)
import authz as az  # noqa: E402  (can, compare)
import devices  # noqa: E402  (a person's own device: calls held for her confirmation)

RUN = b.RUN_ID
TESTS = os.path.join(b.BENCH, "config", "model.tests.yaml")
MODEL = os.path.join(b.BENCH, "config", "model.yaml")
STATUS = {"done": 200, "held": 202, "denied": 403, "hidden": 404, "conflict": 409}
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:600]})
    print("%s %-10s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:600]) if not ok else ""),
          flush=True)
    return ok


def bench_user(user):
    """@bob:acme.example -> @bob:<bench domain> (the bench's accounts only)."""
    m = re.fullmatch(r"@([a-z0-9._=-]+):.+", user)
    if not m or m.group(1) not in [a for a, _ in b.ACCOUNTS]:
        raise SystemExit("model.tests.yaml: %s is not one of the bench's accounts %s" % (user, [a for a, _ in b.ACCOUNTS]))
    return m.group(1)


def fga_check(user_id, permission, key):
    """OpenFGA itself: the daemon's store, its latest model."""
    conf = open(os.path.join(b.HOME, "run", "stroma", "stroma.toml"), encoding="utf-8").read()
    store = re.search(r'^store_id\s*=\s*"([^"]+)"', conf, re.M).group(1)
    url = "http://127.0.0.1:%s/stores/%s/check" % (b.CONF["STROMA_OPENFGA_LOCAL_PORT"], store)
    body = {"tuple_key": {"user": "user:" + urllib.request.quote(user_id, safe="._~-"), "relation": permission,
                          "object": "node:" + key}}
    s, out = b.http("POST", url, body, token=b.SECRETS["OPENFGA_KEY"])
    return out.get("allowed") if s == 200 else ("error", s, out)


class Plan:
    def __init__(self, t):
        self.t = t
        self.people = {}
        self.keys = {}     # name -> key
        self.refs = {}     # name -> ref as created (slug~key)
        self.owner_of_root = {}
        # barriers (inherit: false of a kind, stroma-19): built, asked and given roles by their own owner, as a root
        try:
            kinds = ((yaml.safe_load(open(MODEL, encoding="utf-8")) or {}).get("kinds") or {}).get("kinds") or {}
        except OSError:
            kinds = {}
        self.barrier_kinds = {k for k, d in kinds.items() if (d or {}).get("inherit") is False}

    def barrier(self, name):
        return (self.t.get("kinds") or {}).get(name) in self.barrier_kinds

    def person(self, user):
        local = bench_user(user)
        if local not in self.people:
            self.people[local] = g.Person(local)
        return self.people[local]

    def root_of(self, name):
        """The root above a node, or the nearest barrier (itself included): who owns it sees all of it."""
        while self.t["tree"].get(name) and not self.barrier(name):
            name = self.t["tree"][name]
        return name

    def asker(self, name):
        """Who asks about a node: the owner of its root (she sees all of it)."""
        return self.owner_of_root[self.root_of(name)]

    def build(self):
        t = self.t
        kinds = t.get("kinds") or {}
        missing = [n for n in t["tree"] if n not in kinds]
        if missing:
            raise SystemExit("model.tests.yaml: no kind for %s" % missing)
        for r in t.get("roles", []):
            if r["role"] == "owner" and (t["tree"].get(r["node"]) is None or self.barrier(r["node"])) \
                    and r["node"] not in self.owner_of_root:
                self.owner_of_root[r["node"]] = self.person(r["user"])
        roots = [n for n, p in t["tree"].items() if p is None or self.barrier(n)]
        if any(r not in self.owner_of_root for r in roots):
            raise SystemExit("model.tests.yaml: every root and barrier needs an owner among the roles")
        problems = []
        self.confirmed_from_device = 0
        # Outside the barriers first (built by the owners of the roots), with its roles and visibility; then the
        # barriers and what lies below them, built by their own owners once these hold their roles above (a member of
        # the organisation makes her own space there).
        outside = [(n, p) for n, p in t["tree"].items() if not self.barrier(self.root_of(n)) or p is None]
        inside = [(n, p) for n, p in t["tree"].items() if (n, p) not in outside]
        for part in (outside, inside):
            self.create(part, kinds)
            self.give({n for n, _ in part}, problems)
        for child, parent in (t.get("second_parents") or {}).items():
            s, out = self.asker(child).call("space.add_parent", {"node": self.refs[child], "parent": self.refs[parent]})
            if s != 200:
                problems.append(("second parent", child, parent, s, out))
        return problems

    def create(self, part, kinds):
        left = list(part)
        while left:
            nxt = []
            for name, parent in left:
                if parent is not None and parent not in self.refs:
                    nxt.append((name, parent))
                    continue
                who = self.asker(name)
                ref = g.create(who, "%s %s" % (name, RUN), kinds[name], self.refs.get(parent))
                self.refs[name] = ref
                self.keys[name] = g.node(who, ref).get("key") or ref.split("~")[-1]
            if len(nxt) == len(left):
                raise SystemExit("model.tests.yaml: tree with unknown parents %s" % nxt)
            left = nxt

    def give(self, names, problems):
        """The roles and visibility of the nodes [names]."""
        t = self.t
        # A model may keep roles or visibility for devices (device:): asked through the API, the call waits for the
        # asker's own device; the setup confirms it from there (devices.py), one client run per asker.
        held = {}
        for r in t.get("roles", []):
            if r["node"] not in names:
                continue
            who = self.person(r["user"])
            if r["role"] == "owner" and self.owner_of_root.get(r["node"]) is who:
                continue
            asker = self.asker(r["node"])
            s, out = asker.call("role.grant", {"node": self.refs[r["node"]], "user": who.id, "role": r["role"]})
            if devices.held_for_device(s, out):
                held.setdefault(asker, []).append((devices.held_for_device(s, out), ("role", r)))
            elif s != 200:
                problems.append(("role", r, s, out))
        for name, vis in (t.get("visibility") or {}).items():
            if name not in names:
                continue
            asker = self.asker(name)
            s, out = asker.call("space.set_visibility", {"node": self.refs[name], "visibility": vis})
            if devices.held_for_device(s, out):
                held.setdefault(asker, []).append((devices.held_for_device(s, out), ("visibility", name, vis)))
            elif s != 200:
                problems.append(("visibility", name, vis, s, out))
        for asker, calls in held.items():
            answers = devices.decide(asker, [c for c, _ in calls])
            for c, what in calls:
                if devices.approved(answers.get(c)):
                    self.confirmed_from_device += 1
                else:
                    problems.append(what + ("not confirmed from %s's device" % asker.user, answers.get(c)))

    def value(self, v):
        if isinstance(v, str) and v.startswith("$") and v[1:] in self.refs:
            return self.refs[v[1:]]
        if isinstance(v, str) and v.startswith("@"):
            return self.person(v).id
        if isinstance(v, dict):
            return {k: self.value(x) for k, x in v.items()}
        if isinstance(v, list):
            return [self.value(x) for x in v]
        return v


def main():
    t = yaml.safe_load(open(TESTS, encoding="utf-8"))
    model = yaml.safe_load(open(MODEL, encoding="utf-8"))
    check("M0", "the tests are those of the model the daemon runs (%s)" % model.get("name"),
          t.get("model") == model.get("name"), (t.get("model"), model.get("name")))
    plan = Plan(t)
    problems = plan.build()
    check("M1", "the tree built through the API: %d nodes, %d roles, %d visibilities, %d second parents (%d confirmed "
          "from the asker's device)" % (len(plan.refs), len(t.get("roles", [])), len(t.get("visibility") or {}),
                                         len(t.get("second_parents") or {}), plan.confirmed_from_device),
          not problems, problems)
    cmp = az.compare()
    check("M2", "the tuples writer caught up: stroma authz compare, 0 differences between Postgres and OpenFGA",
          not cmp.get("lagging") and "error" not in cmp and cmp.get("missing", 1) == 0 and cmp.get("extra", 1) == 0,
          cmp)

    by_criterion = {}
    pg_bad, fga_bad = [], []
    for c in t.get("checks", []):
        crit = c.get("criterion", "other")
        who = plan.person(c["user"])
        key = plan.keys[c["node"]]
        got = az.can(plan.asker(c["node"]), who.id, c["permission"], key)
        pg_ok = got.get("allowed") is c["allowed"]
        fga = fga_check(who.id, c["permission"], key)
        fga_ok = fga is c["allowed"]
        line = "%s %s %s: %s" % (bench_user(c["user"]), c["permission"], c["node"], c["allowed"])
        if not pg_ok:
            pg_bad.append((line, got))
        if not fga_ok:
            fga_bad.append((line, fga))
        st = by_criterion.setdefault(crit, {"checks": 0, "pg": 0, "fga": 0, "actions": 0, "done": 0, "bad": []})
        st["checks"] += 1
        st["pg"] += pg_ok
        st["fga"] += fga_ok
        if not (pg_ok and fga_ok):
            st["bad"].append(line)
    n = len(t.get("checks", []))
    check("M3", "%d checks evaluated from Postgres (GET /can) answer as the file says" % n, not pg_bad, pg_bad)
    check("M4", "%d checks asked of OpenFGA itself answer as the file says" % n, not fga_bad, fga_bad)

    act_bad = []
    for i, a in enumerate(t.get("actions", []), 1):
        crit = a.get("criterion", "other")
        who = plan.person(a["as"])
        expect = a["expect"] if isinstance(a["expect"], list) else [a["expect"]]
        want = [e if isinstance(e, int) else STATUS[e] for e in expect]
        s, out = who.call(a["action"], plan.value(a.get("input", {})))
        text = json.dumps(out)
        ok = s in want and (not a.get("error") or a["error"] in text) and (not a.get("code") or out.get("code") == a["code"])
        # then: the asker's rights on the node the action answered (GET /can, with its reason).
        for th in a.get("then") or []:
            node = out.get("node") if isinstance(out, dict) else None
            got = az.can(who, who.id, th["permission"], node) if node else {"error": "no node in the answer"}
            if got.get("allowed") is not th["allowed"] or (th.get("reason") and th["reason"] not in got.get("reason", "")):
                ok = False
                text += " then %s: %s" % (th, json.dumps(got)[:200])
        st = by_criterion.setdefault(crit, {"checks": 0, "pg": 0, "fga": 0, "actions": 0, "done": 0, "bad": []})
        st["actions"] += 1
        st["done"] += ok
        if not ok:
            line = "%d %s %s by %s: want %s%s, got %s %s" % (i, a["action"], a.get("input"), bench_user(a["as"]), want,
                                                            " " + a.get("error", a.get("code", "")), s, text[:300])
            act_bad.append(line)
            st["bad"].append(line)
        if a.get("pause"):
            time.sleep(float(a["pause"]))
    check("M5", "%d actions answer with the status expected" % len(t.get("actions", [])), not act_bad, act_bad)

    for crit, st in by_criterion.items():
        check("M-" + re.sub(r"[^A-Za-z0-9]+", "-", crit)[:8],
              "%s: %d/%d checks on Postgres, %d/%d in OpenFGA, %d/%d actions"
              % (crit, st["pg"], st["checks"], st["fga"], st["checks"], st["done"], st["actions"]),
              not st["bad"], st["bad"])

    # Tidy: the run's roots archived when their kind allows it (as the other series do).
    for root, who in plan.owner_of_root.items():
        who.call("space.archive", {"node": plan.refs[root]})
    return 0


if __name__ == "__main__":
    if not os.path.exists(TESTS):
        # Nothing to test is not a pass: said once, exit 2 (bench/run.sh --series all and bench/night.sh leave MODEL
        # out where no tests exist, and say so)
        print("no bench/config/model.tests.yaml in the deployed copy (a developer's overlay brings it): nothing to run")
        print("RESUME MODEL: not run (no tests)", flush=True)
        sys.exit(2)
    try:
        main()
    finally:
        ok = sum(1 for r in results if r["ok"])
        print("RESUME MODEL: %d/%d ok" % (ok, len(results)), flush=True)
        state = os.path.join(b.HOME, "state", "model-last.json")
        with open(state, "w", encoding="utf-8") as fh:
            json.dump({"run": RUN, "source": open(os.path.join(b.BENCH, "..", ".source-sha")).read().strip(),
                       "results": results}, fh, indent=1)
    sys.exit(0 if results and all(r["ok"] for r in results) else 1)
