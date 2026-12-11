#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""REQUESTS series of the Stroma test bench (stroma-05-requests). Runs on the server, as root, through
bench/run.sh --series requests (which holds the bench lock). Standard library here; the encrypted part runs
in a node container with matrix-js-sdk and its Rust crypto (requests-client.mjs), as Element Web does.

Bob owns the run's tree (Req > Website); Carla and Dan have no role there (Dan, not Eve: since stroma-06 Eve is the
bench's agent, kept vouched for by the APPROVAL series).
  Q1  one command center (stroma-16): a command in the clear direct message with @stroma is not run, it points
      to the command center, created by @stroma_device (MSC4190 device), m.room.encryption with
      rotation_period_msgs 1, the person invited; her Impulse room too
  Q2  Bob's device is cross-signed by his identity (kept between runs)
  Q3  Bob verifies Stroma by emojis: Stroma's emojis on /_stroma/verify (HTTPS, not Matrix), confirmed there
  Q4  Stroma's device then holds Bob's identity as verified
  Q5  a request from Bob's verified device runs ("create project … under \"Website …\"", by name)
  Q6  idempotence: the same request ID twice runs once (the second answer is the first, marked replay)
  Q7  a new device of Bob he did not verify: refused (device_unsigned)
  Q8  a request whose key Stroma only got by import (device signed, key withheld then imported): refused
  Q9  Dan confirms the emojis on his side and through Matrix only: not verified, refused (identity_unverified)
  Q10 "They don't match" on the page cancels
  Q11 attestation: Bob vouches for Carla's master key (a wrong key refused); Stroma holds Carla as verified
  Q12 Carla, verified, without a role: refused by the model, with the reason
  Q13 Carla's identity reset: refused (identity_changed)
  Q14 a command in the unencrypted direct message is never run (D13 reversed, stroma-16): it points to the
      command center
  Q15 journal in the space: @stroma's line in Website's room (who, action, outcome, call, device), without the
      input; the vouch's line in Req's room without the master key
  Q16 journal in Postgres: the call carries the device proof; the idempotent request is one call; refusals by R3
      are in request_log and never reached the write path
  Q17 /_stroma/verify asks for its code (no code, a wrong code: 401)
  Q18 a command that misses a field opens its form in a thread: the question, the answer, the recap and its poll,
      confirmed by an encrypted poll response (stroma-16)
  Q19 a secret is asked by a one-time link to Stroma's page, never in a message; the link works once
  Q20 the secret typed there is in no journal (action_calls, request_log)

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/requests-last.json.
"""
import base64
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402

RUN = b.RUN_ID
HERE = os.path.dirname(os.path.abspath(__file__))
STATE = os.path.join(b.HOME, "state", "requests-client")
NODE_IMAGE = "node:24-bookworm-slim"
DEVICE = b.DEVICE
VERIFY = "https://stroma.%s/_stroma/verify" % b.DOMAIN
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": "" if ok else str(detail)[:400]})
    print("%s %-4s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:400]) if not ok else ""),
          flush=True)
    return ok


def secure_room(person):
    """The person's command center (stroma-16), as @stroma points to it from a direct message: a command written in
    the clear is never run there, the answer links to the command center (created with Impulse when she has none)."""
    room = g.command_room(person)
    reply = g.ask(person, room, "!help", "not run here", timeout=90)
    m = re.search(r"matrix\.to/#/(![^ ?\s\"<]+)", (reply or {}).get("body", ""))
    return room, (m.group(1) if m else None), reply


def allow_identity_reset(user):
    """The user may replace their cross-signing keys for 10 minutes: the call MAS makes when a person resets their
    identity (Synapse's MAS API, with the shared secret; MAS itself has no command for it)."""
    code = ("import json,urllib.request,sys;r=urllib.request.Request('http://localhost:8008/_synapse/mas/"
            "allow_cross_signing_reset',method='POST',data=json.dumps({'localpart':sys.argv[1]}).encode(),"
            "headers={'Authorization':'Bearer '+sys.argv[2],'Content-Type':'application/json'});"
            "print(urllib.request.urlopen(r,timeout=10).status)")
    try:
        out = b.dc("exec", "-T", "synapse", "python", "-c", code, user, b.SECRETS["MAS_SYNAPSE_SECRET"])
        return out.stdout.strip() == "200"
    except subprocess.CalledProcessError:
        return False


def node_client():
    os.makedirs(STATE, mode=0o700, exist_ok=True)
    pkg = os.path.join(HERE, "requests-client.package.json")
    target = os.path.join(STATE, "package.json")
    fresh = not os.path.isdir(os.path.join(STATE, "node_modules", "matrix-js-sdk"))
    if fresh or open(pkg).read() != (open(target).read() if os.path.exists(target) else ""):
        shutil.copyfile(pkg, target)
        subprocess.run(["docker", "run", "--rm", "-v", STATE + ":/state", "-w", "/state", NODE_IMAGE,
                        "npm", "install", "--no-audit", "--no-fund", "--loglevel=error"],
                       check=True, capture_output=True, text=True, timeout=600)


def run_client(plan, users=("bob", "carla", "dan"), on_phase=None):
    """Runs the encrypted client (requests-client.mjs) with `plan` (its `mode`: requests by default, or approval).
    `on_phase(name, data)`: called when the client stops at a phase (MCP series); its answer goes back as a file."""
    env = {"DOMAIN": b.DOMAIN, "DEVICE": b.DEVICE, "RUN": RUN, "VERIFY_CODE": b.SECRETS["STROMA_VERIFY_CODE"], "PLAN": json.dumps(plan),
           "STATE": "/state"}
    for u in users:
        env["PASSWORD_" + u.upper()] = b.password(u)
    args = ["docker", "run", "--rm", "--network", "host", "-v", HERE + ":/w:ro", "-v", STATE + ":/state"]
    for k in env:
        args += ["-e", k]
    args += [NODE_IMAGE, "sh", "-c", "cp /w/requests-client.mjs /state/ && node /state/requests-client.mjs"]
    p = subprocess.Popen(args, env={**os.environ, **env}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    timer = threading.Timer(1200, p.kill)
    timer.start()
    facts = {}
    try:
        for line in p.stdout:
            try:
                o = json.loads(line)
            except ValueError:
                continue
            if o.get("need") == "allow_reset":
                # A reset of the identity, as MAS allows it; the client waits for the flag file.
                allow_identity_reset(o["user"])
                open(os.path.join(STATE, "allow-%s.ok" % o["user"]), "w").close()
            elif o.get("need") == "phase":
                answer = {}
                try:
                    answer = (on_phase(o.get("name"), o.get("data") or {}) if on_phase else {}) or {}
                except Exception as err:  # noqa: BLE001
                    check("Q97", "the series answered the client's phase %s" % o.get("name"), False, repr(err))
                tmp = os.path.join(STATE, "phase-%s.tmp" % o.get("name"))
                with open(tmp, "w") as f:
                    json.dump(answer, f)
                os.replace(tmp, os.path.join(STATE, "phase-%s.json" % o.get("name")))
            elif "facts" in o:
                facts = o["facts"]
            elif "code" in o:
                check(o["code"], o["label"], o["ok"], o.get("detail", ""))
        p.wait()
    finally:
        timer.cancel()
    if not facts:
        check("Q98", "the encrypted client printed its facts", False, (p.stderr.read() if p.stderr else "")[-400:])
    return facts


def page_status(code):
    req = urllib.request.Request(VERIFY)
    if code is not None:
        req.add_header("Authorization", "Basic " + base64.b64encode(("stroma:" + code).encode()).decode())
    try:
        with urllib.request.urlopen(req, timeout=20) as res:
            return res.status
    except urllib.error.HTTPError as err:
        return err.code


def journal_lines(person, room):
    return [e["content"] for e in person.notices(room) if (g.NS + ".call.v1") in e.get("content", {})]


def main():
    bob, carla, dan = g.Person("bob"), g.Person("carla"), g.Person("dan")
    root = None
    try:
        root = g.create(bob, "Req %s" % RUN, "organization")
        website_name = "Website %s" % RUN
        website = g.create(bob, website_name, "team", root)
        root_room, website_room = g.room_of(bob, root), g.room_of(bob, website)
        for r in (root_room, website_room):
            g.accept(bob, r)
        rooms = {}
        for p in (bob, carla, dan):
            _, rooms[p.user], reply = secure_room(p)
            if rooms[p.user]:
                g.accept(p, rooms[p.user])
        create = bob.state(rooms["bob"], "m.room.create") if rooms["bob"] else None
        enc = bob.state(rooms["bob"], "m.room.encryption") if rooms["bob"] else None
        create_ev = None
        if rooms["bob"]:
            s, body = bob.mx("GET", "/rooms/%s/state" % g.enc(rooms["bob"]))
            create_ev = next((e for e in (body.get("value", body) if isinstance(body, dict) else body or [])
                              if isinstance(e, dict) and e.get("type") == "m.room.create"), None)
        impulse = b.sql("SELECT room_id FROM request_rooms WHERE user_id = %s AND purpose = 'impulse' "
                        "ORDER BY created_at DESC LIMIT 1" % b.q(bob.id))
        check("Q1", "one command center (stroma-16): a command in the clear direct message with @stroma is not run, it "
              "points to the command center, created by @stroma_device (rotation_period_msgs 1), Bob invited; his Impulse "
              "room exists too",
              all(rooms.values()) and create is not None and (create_ev or {}).get("sender") == DEVICE
              and (enc or {}).get("rotation_period_msgs") == 1 and "not run here" in (reply or {}).get("body", "")
              and bool(impulse),
              (rooms, create_ev and create_ev.get("sender"), enc, impulse, reply))

        node_client()
        plan = {"ns": g.NS, "rooms": rooms, "root": root, "website": website, "website_name": website_name}
        facts = run_client(plan)

        # Q14: the unencrypted direct message (D13 reversed, stroma-16): nothing runs there.
        dm = g.command_room(bob)
        name = "Clear %s" % RUN
        reply = g.ask(bob, dm, "!create project \"%s\" under %s" % (name, website), "command center", timeout=60)
        made = b.sql("SELECT count(*) FROM action_calls WHERE input->>'name' = %s" % b.q(name))
        check("Q14", "a command in the unencrypted direct message is never run (no call): the answer points to the "
              "command center",
              reply and "not run here" in reply.get("body", "") and made == "0", (reply, made))

        # Q15: journal lines in the rooms of the spaces concerned.
        lines = journal_lines(bob, website_room)
        done = [x for x in lines if x[g.NS + ".call.v1"].get("call_id") == facts.get("homepage_call")]
        refused = [x for x in lines if x[g.NS + ".call.v1"].get("call_id") == facts.get("no_right_call")]
        vouch = [x for x in journal_lines(bob, root_room) if x[g.NS + ".call.v1"].get("call_id") == facts.get("vouch_call")]
        mk = facts.get("carla_master_key") or "-"
        clean = all(("Homepage" not in json.dumps(x)) and (mk not in json.dumps(x)) for x in lines + vouch)
        check("Q15", "journal in the space: who, action, outcome, call and device in Website's room (done and refused) and "
              "Req's room (vouch), never the input",
              len(done) == 1 and done[0][g.NS + ".call.v1"].get("status") == "done"
              and done[0][g.NS + ".call.v1"].get("user") == bob.id and len(refused) == 1
              and refused[0][g.NS + ".call.v1"].get("code") == "refused_by_model" and len(vouch) == 1 and clean,
              {"done": done, "refused": refused, "vouch": vouch, "clean": clean, "lines": len(lines)})

        # Q16: the journal in Postgres.
        proof = b.sql("SELECT actor_proof::text FROM action_calls WHERE call_id = %s" % b.q(facts.get("homepage_call") or "-"))
        idem = b.sql("SELECT count(*) FROM action_calls WHERE action = 'space.create' AND input->>'name' = %s"
                     % b.q("Idem " + RUN))
        unsigned_calls = b.sql("SELECT count(*) FROM action_calls WHERE input->>'name' IN (%s, %s)"
                               % (b.q("Unsigned " + RUN), b.q("Imported " + RUN)))
        codes = b.sql("SELECT string_agg(DISTINCT code, ',') FROM request_log WHERE created_at > now() - interval '30 minutes' "
                      "AND status = 'refused'")
        p = json.loads(proof) if proof else {}
        check("Q16", "journal: the call carries the device proof (verified); one call for the repeated request; refusals of "
              "R3 recorded in request_log, never on the write path",
              p.get("via") == "device" and p.get("identity") == "verified" and idem == "1" and unsigned_calls == "0"
              and all(c in (codes or "") for c in ("device_unsigned", "key_imported", "identity_unverified", "identity_changed")),
              {"proof": p, "idem": idem, "unsigned_calls": unsigned_calls, "codes": codes})

        secret = facts.get("secret_value") or "-"
        leaks = b.sql("SELECT (SELECT count(*) FROM action_calls WHERE input::text LIKE %s) + "
                      "(SELECT count(*) FROM request_log WHERE reply::text LIKE %s)"
                      % (b.q("%" + secret + "%"), b.q("%" + secret + "%")))
        sec = b.sql("SELECT input->>'account' FROM action_calls WHERE call_id = %s" % b.q(facts.get("secret_call") or "-"))
        check("Q20", "the secret typed on its page is in no journal: neither action_calls (journaled [secret]) nor "
              "request_log", leaks == "0" and facts.get("secret_call") and secret not in (sec or ""), (leaks, sec))

        check("Q17", "/_stroma/verify (through Traefik, HTTPS) asks for its code: none or a wrong one is 401, the right one 200",
              page_status(None) == 401 and page_status("wrong-code-123") == 401
              and page_status(b.SECRETS["STROMA_VERIFY_CODE"]) == 200,
              (page_status(None), page_status("wrong-code-123")))
    except Exception as err:  # noqa: BLE001
        check("Q99", "the series ran to the end", False, repr(err))
    finally:
        if root:
            bob.call("space.archive", {"node": root})
        for p in (bob, carla, dan):
            p.logout()
    ok = sum(1 for r in results if r["ok"])
    with open(os.path.join(b.HOME, "state", "requests-last.json"), "w") as f:
        json.dump({"run": RUN, "results": results}, f, indent=1)
    print("RESUME REQUESTS: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


if __name__ == "__main__":
    main()
