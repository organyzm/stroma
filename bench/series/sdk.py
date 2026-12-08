#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""SDK series of the Stroma test bench (stroma-09-sdk-cli). Runs on the server, as root, through
bench/run.sh --series sdk (which holds the bench lock).

A third-party script written with @matrix-stroma/sdk only (series/sdk-client.mts, in a node container, host network) replays the
README's Acme quickstart with Alice as Lea (owner), Bob as Tom (member of Website redesign) and Carla as Ms Dupont
(guest of Homepage), and uses the tickets capability (examples/capabilities/tickets: capability() and serve() of the
SDK, its manifest written by the SDK, run by Node from its TypeScript sources in the capability-tickets container):
  S1-S15  (the script) sign-in through MAS and OpenID; the organisation; roles; who can do what; search and the tree;
          capabilities with a write-only account; an approval (held, listed for Lea, followed by Tom, hidden from Carla;
          deciding needs a device); Lea's send at once; a refusal's stable code; a move previewed then done and a
          set_kind; tickets.open calling the API back as Tom; Tom's journal; the guest refused and the catalog from the
          SDK's manifest; the archive relayed to the capability as a signed webhook
  S16  Mailpit: Lea's e-mail arrived once, Tom's held one did not leave
  S17  the capability written with serve() refuses a changed body, an old timestamp and a missing signature (401), and
       answers a replayed call ID with the first result (inside its container, with its own secret)
  S18  stroma (the CLI) signs in like any client: init, nodes create, search, can (no), call key=value, calls
  S19  stroma install checks the SDK's manifest and prints the configuration entry; stroma rebuild in the daemon's
       container: the ancestors table and the OpenFGA tuples rebuilt from Postgres, 0 differences

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/sdk-last.json.
"""
import json
import os
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402

RUN = b.RUN_ID
SRC = os.path.join(b.HOME, "src")
NODE_IMAGE = "node:24-bookworm-slim"
IMAGE = "stroma-daemon:" + b.CONF["STROMA_BENCH_NAME"]
MAILPIT = "http://127.0.0.1:" + b.CONF["STROMA_MAILPIT_LOCAL_PORT"]
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:400]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:400]) if not ok else ""),
          flush=True)
    return ok


def run_script():
    """The SDK script, from the copied repository (TypeScript run as it is by Node, the SDK's sources linked)."""
    plan = {"run": RUN, "domain": b.DOMAIN, "api": b.DAEMON, "public": g.PUBLIC, "homeserver": b.HS,
            "mailpit_host": "%s-mailpit" % b.CONF["STROMA_BENCH_NAME"],
            "passwords": {u: b.SECRETS["PASSWORD_" + u.upper()] for u in ("alice", "bob", "carla")}}
    env = {**os.environ, "PLAN": json.dumps(plan)}
    args = ["docker", "run", "--rm", "--network", "host", "-e", "PLAN", "-e", "NODE_NO_WARNINGS=1",
            "-v", SRC + ":/src:ro", "-w", "/src/bench/series", NODE_IMAGE,
            "node", "--conditions=stroma-source", "sdk-client.mts"]
    p = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    timer = threading.Timer(900, p.kill)
    timer.start()
    facts = None
    try:
        for line in p.stdout:
            try:
                o = json.loads(line)
            except ValueError:
                continue
            if "facts" in o:
                facts = o["facts"]
            elif "code" in o:
                check(o["code"], o["label"], o["ok"], o.get("detail", ""))
        p.wait()
    finally:
        timer.cancel()
    if facts is None:
        check("S98", "the SDK script printed its facts", False, (p.stderr.read() if p.stderr else "")[-400:])
    return facts or {}


def mails(subject):
    s, body = b.http("GET", MAILPIT + "/api/v1/messages?limit=200")
    return [m for m in body.get("messages", []) if m.get("Subject") == subject] if s == 200 else []


SIGNATURES = r"""
const fs = require("node:fs"), crypto = require("node:crypto");
const secret = fs.readFileSync("/run/stroma/signing_secret", "utf8").trim();
const sign = (body, t) => "t=" + t + ",v1=" + crypto.createHmac("sha256", secret).update(t + ".").update(body).digest("hex");
const now = Math.floor(Date.now() / 1000);
const run = process.argv[1];
const body = JSON.stringify({ v: 1, call_id: "sdk-series-" + run, action: "tickets.stats", capability: "tickets",
  instance: "default", node: { id: "x~aaaa", key: "aaaa", name: "X", kind: "project" },
  actor: { user: "@bench:invalid", kind: "person" }, input: { node: "x~aaaa" }, settings: null, account: null,
  api: null, at_ms: now * 1000 });
const post = async (b, sig) => {
  const h = { "Content-Type": "application/json", "Stroma-Call-Id": "sdk-series-" + run };
  if (sig) h["Stroma-Signature"] = sig;
  const r = await fetch("http://127.0.0.1:8090/actions/tickets.stats", { method: "POST", body: b, headers: h });
  return [r.status, await r.json()];
};
(async () => {
  const out = {};
  out.changed = (await post(body.replace('tickets.stats",', 'tickets.stats" ,'), sign(body, now)))[0];
  out.old = (await post(body, sign(body, now - 600)))[0];
  out.none = (await post(body, null))[0];
  out.wrong = (await post(body, "t=" + now + ",v1=" + "0".repeat(64)))[0];
  out.first = await post(body, sign(body, now));
  out.again = await post(body, sign(body, now));
  console.log(JSON.stringify(out));
})();
"""


def cli(token, *args, mounts=()):
    cmd = ["docker", "run", "--rm", "--network", "host", "-e", "STROMA_MATRIX_TOKEN", "--entrypoint", "stroma"]
    for m in mounts:
        cmd += ["-v", m]
    cmd += [IMAGE, "--api", b.DAEMON, "--homeserver", b.HS, *args]
    p = subprocess.run(cmd, env={**os.environ, "STROMA_MATRIX_TOKEN": token}, capture_output=True, text=True, timeout=120)
    return p.returncode, p.stdout, p.stderr


def main():
    facts = {}
    try:
        facts = run_script()

        # S16: the e-mails.
        now, held = mails(facts.get("subject_now", "-")), mails(facts.get("subject_held", "-"))
        check("S16", "Mailpit: Lea's e-mail arrived once (sent with the account set through the SDK), Tom's held one "
              "did not leave", len(now) == 1 and not held, {"now": len(now), "held": len(held)})

        # S17: signatures at the capability written with serve().
        out = b.dc("exec", "-T", "capability-tickets", "node", "-e", SIGNATURES, RUN).stdout.strip().splitlines()[-1]
        r = json.loads(out)
        check("S17", "the capability written with serve() refuses a changed body, an old timestamp, a missing or wrong "
              "signature (401); a replayed call ID gets the first result", r["changed"] == 401 and r["old"] == 401
              and r["none"] == 401 and r["wrong"] == 401 and r["first"][0] == 200 and r["again"][0] == 200
              and r["again"][1].get("replayed") is True and r["again"][1]["output"] == r["first"][1]["output"], r)

        # S18: the command line, as Alice.
        alice = g.Person("alice")
        try:
            rc, root, err = cli(alice.token, "init", "CLI %s" % RUN)
            root = root.strip()
            rc2, sub, _ = cli(alice.token, "nodes", "create", "Ledger %s" % RUN, "--kind", "folder", "--parent", root)
            sub_id = json.loads(sub or "{}").get("node", "")
            rc3, found, _ = cli(alice.token, "search", "ledger", RUN)
            rc4, can, _ = cli(alice.token, "can", "@bob:%s" % b.DOMAIN, "view", root)
            rc5, ren, _ = cli(alice.token, "call", "space.rename", "node=%s" % sub_id, "name=Books %s" % RUN)
            rc6, calls, _ = cli(alice.token, "calls", "--limit", "3")
            last = json.loads(calls or "{}").get("calls", [])
            check("S18", "stroma (CLI): init makes a root, nodes create, search finds it with the path, can says no for "
                  "Bob (exit 1), call key=value renames, calls lists Alice's journal", rc == 0 and "~" in root
                  and rc2 == 0 and sub_id and rc3 == 0 and sub_id in found and ("CLI %s" % RUN) in found and rc4 == 1
                  and can.startswith("no") and rc5 == 0 and rc6 == 0 and last and last[0]["action"] == "space.rename",
                  {"init": (rc, root, err[-200:]), "create": rc2, "search": found[-300:], "can": (rc4, can), "rename": rc5,
                   "calls": [c.get("action") for c in last]})
            if root:
                cli(alice.token, "nodes", "archive", root)
        finally:
            alice.logout()

        # S19: install and rebuild.
        man = os.path.join(SRC, "examples", "capabilities", "tickets", "capability.toml")
        p = subprocess.run(["docker", "run", "--rm", "--entrypoint", "stroma", "-v", man + ":/m/tickets.toml:ro", IMAGE,
                            "install", "/m/tickets.toml", "--url", "http://tickets:8090", "--secret-file",
                            "/tmp/tickets_signing", "--public-url", "https://tickets.example"],
                           capture_output=True, text=True, timeout=120)
        # The tuples writer follows the change feed: compared again until it caught up (as AUTHZ Z7 does).
        for _ in range(10):
            rb = subprocess.run(["docker", "compose", "--project-directory", b.BENCH, "-f",
                                 os.path.join(b.BENCH, "compose.yaml"), "--env-file", os.path.join(b.BENCH, "bench.conf"),
                                 "exec", "-T", "stroma", "stroma", "rebuild", "--config", "/config/stroma.toml"],
                                capture_output=True, text=True, timeout=180)
            try:
                rep = json.loads(rb.stdout)
            except ValueError:
                rep = {}
            if rb.returncode == 0:
                break
            time.sleep(3)
        anc, tup = rep.get("ancestors", {}), rep.get("tuples", {})
        check("S19", "stroma install checks the manifest the SDK wrote (2 actions) and prints the service entry; stroma "
              "rebuild: the ancestors table and the OpenFGA tuples rebuilt from Postgres, 0 differences",
              p.returncode == 0 and 'url = "http://tickets:8090"' in p.stdout and "tickets.open" in p.stderr
              and rb.returncode == 0 and anc.get("rows", 0) > 0 and not anc.get("missing") and not anc.get("extra")
              and tup.get("missing") == 0 and tup.get("extra") == 0,
              {"install": (p.returncode, p.stdout[-200:], p.stderr[-200:]), "rebuild": (rb.returncode, rb.stderr[-200:]),
               "ancestors": {k: anc.get(k) for k in ("rows", "edges")}, "tuples": tup})
    except Exception as err:  # noqa: BLE001
        check("S99", "the series ran to the end", False, repr(err))
    ok = sum(1 for x in results if x["ok"])
    with open(os.path.join(b.HOME, "state", "sdk-last.json"), "w") as f:
        json.dump({"run": RUN, "results": results, "facts": facts}, f, indent=1)
    print("RESUME SDK: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


if __name__ == "__main__":
    main()
