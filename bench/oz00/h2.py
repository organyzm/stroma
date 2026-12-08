#!/usr/bin/env python3
# oz-stroma-00 (throwaway), hypothesis 2, server side (root): h2.py setup -> one line H2PLAN {...} for the browser
# driver (short-lived, never written to disk); h2.py check -> the journal lines and the request log.
import json, os, secrets, subprocess, sys, time, urllib.parse
sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b  # noqa: E402
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from h1 import P, out, enc  # noqa: E402

STATE = os.path.join(b.HOME, "state", "oz00-h2.json")
TAG = secrets.token_hex(3)
FRESH = ["frank" + TAG, "gina" + TAG]


def mas_user(user, pw):
    base = ["exec", "-T", "mas", "mas-cli", "manage"]
    try:
        b.dc(*base, "register-user", "-c", "/config/config.yaml", "--yes", "--ignore-password-complexity",
             "--password", pw, "--display-name", user.capitalize(), user)
    except subprocess.CalledProcessError:
        b.dc(*base, "set-password", "-c", "/config/config.yaml", "--ignore-complexity", user, pw)


def setup():
    pw = {u: secrets.token_urlsafe(18) for u in FRESH}
    for u, p in pw.items():
        mas_user(u, p)
    ns = b.http("GET", b.DAEMON + "/healthz")[1].get("event_ns", "")
    alice = P("alice"); alice.stroma()
    tag = TAG
    s, root = alice.call("space.create", {"name": "Essai R3 %s" % tag, "kind": "organization"})
    s, web = alice.call("space.create", {"name": "Web", "kind": "team", "parent": root["node"]})
    for u in ["bob"] + FRESH:
        out("GRANT " + u, alice.call("role.grant", {"node": web["node"], "user": "@%s:%s" % (u, b.DOMAIN), "role": "member"}))
    plan = {"ns": ns, "root": root["node"], "web": web["node"], "tag": tag, "hs": b.HS, "domain": b.DOMAIN,
            "verify": "https://stroma.%s/_stroma/verify" % b.DOMAIN, "code": b.SECRETS["STROMA_VERIFY_CODE"],
            "pw": dict(pw, bob=b.SECRETS["PASSWORD_BOB"]), "users": {"verified": FRESH[0], "tofu": FRESH[1]}}
    json.dump({"root": root["node"], "web": web["node"], "tag": tag}, open(STATE, "w"))
    print("H2PLAN " + json.dumps(plan), flush=True)


def check():
    st = json.load(open(STATE))
    alice = P("alice"); alice.stroma()
    s, node = b.http("GET", b.DAEMON + "/_stroma/v0/nodes/" + st["web"], token=alice.session)
    room = node.get("room_id")
    alice.mx("POST", "/join/" + enc(room), {})
    s, body = alice.mx("GET", "/rooms/%s/messages?dir=b&limit=40" % enc(room))
    lines = [{"sender": e["sender"], "body": e["content"].get("body"),
              "call": {k: v for k, v in e["content"].items() if k.endswith(".call.v1")}}
             for e in body.get("chunk", []) if e.get("type") == "m.room.message"]
    out("WEB ROOM LINES", lines)
    out("REQUEST_LOG", b.sql("SELECT user_id, request_id, device_id, action, status, code, left(coalesce(reason,''),140) FROM request_log "
                             "ORDER BY created_at DESC LIMIT 12"))
    out("CHILDREN of Web", b.sql("SELECT n.name, n.kind, n.room_origin FROM nodes n JOIN edges e ON e.child=n.key "
                                 "WHERE e.parent=%s" % b.q(st["web"])))


{"setup": setup, "check": check}[sys.argv[1]]()
