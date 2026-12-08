#!/usr/bin/env python3
# oz-stroma-00 (throwaway): hypothesis 1 as in production, where the core account @organyzm is an existing MAS account
# (the desk appservice only names it, non-exclusive). Here @oz00core plays it. Server side (root):
#   h1m.py prepare   (before switch.sh core)    h1m.py observe   (after)
import json, os, secrets, subprocess, sys, time
sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series"); sys.path.insert(0, "/tmp/oz00")
import bench as b  # noqa: E402
from h1 import P, out, enc, TEMPLATE_PL, pick  # noqa: E402

U = "oz00core"
ME = "@%s:%s" % (U, b.DOMAIN)
STATE = os.path.join(b.HOME, "state", "oz00-h1m.json")
PWF = os.path.join(b.HOME, "state", "oz00-core.pw")


def login(pw):
    return b.http("POST", b.HS + "/_matrix/client/v3/login", {"type": "m.login.password",
                  "identifier": {"type": "m.id.user", "user": U}, "password": pw})


def prepare():
    pw = secrets.token_urlsafe(18)
    open(PWF, "w").write(pw); os.chmod(PWF, 0o600)
    base = ["exec", "-T", "mas", "mas-cli", "manage"]
    b.dc(*base, "register-user", "-c", "/config/config.yaml", "--yes", "--ignore-password-complexity",
         "--password", pw, "--display-name", "Organyzm (core)", U)
    s, body = login(pw)
    tok = body.get("access_token")
    out("MAS login of the core account", s)
    mx = lambda m, p, bd=None: b.http(m, b.HS + "/_matrix/client/v3" + p, bd, token=tok)
    alice = P("alice")
    s, sp = mx("POST", "/createRoom", {"room_version": "12", "preset": "private_chat", "name": "Org MAS (oz00)",
               "creation_content": {"type": "m.space", "me.organyzm.kind": "organization"},
               "power_level_content_override": dict(TEMPLATE_PL, users={alice.id: 100}), "invite": [alice.id]})
    out("CREATE space by the MAS account", [s, sp])
    out("JOIN alice", alice.mx("POST", "/join/" + enc(sp["room_id"]), {})[0])
    json.dump({"space": sp["room_id"]}, open(STATE, "w"))


def observe():
    st = json.load(open(STATE)); space = st["space"]
    pw = open(PWF).read()
    s, body = login(pw)
    out("MAS login of the core account after the exclusive registration", [s, body.get("errcode"), body.get("error")])
    AS = b.SECRETS["STROMA_AS_TOKEN"]
    s, r = b.http("PUT", b.HS + "/_matrix/client/v3/rooms/%s/send/m.room.message/oz00m%f" % (enc(space), time.time()),
                  {"msgtype": "m.notice", "body": "sent by the appservice as its sender"}, token=AS)
    out("AS writes as the core account", [s, r])
    alice = P("alice")
    s, body = alice.mx("POST", "/createRoom", {"preset": "trusted_private_chat", "is_direct": True, "invite": [ME], "name": "Stroma"})
    dm = body.get("room_id")
    b.wait_for(lambda: (alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(dm), enc(ME)))[1] or {}).get("membership") == "join", 30, 0.5)
    first = alice.ask(dm, "!help", sender=ME, timeout=30)
    out("DM with the core account answered by Stroma", (first or "")[:200])
    out("ADOPT", alice.ask(dm, "!adopt %s organization" % space, sender=ME, timeout=60))
    out("SET created", b.sql("UPDATE nodes SET room_origin='created' WHERE room_id=%s RETURNING key" % b.q(space)))
    b.dc("restart", "stroma")
    time.sleep(25)
    out("FINDINGS", b.sql("SELECT finding, outcome FROM reconcile_findings WHERE room_id=%s ORDER BY id" % b.q(space)))
    s, stt = b.http("GET", b.HS + "/_matrix/client/v3/rooms/%s/state" % enc(space), token=AS)
    pl = pick(stt, "m.room.power_levels")
    out("PL after (invite, users, events.m.space.child)", [pl.get("invite"), pl.get("users"), pl.get("events", {}).get("m.space.child")])
    out("STROMA device", b.dc("logs", "--no-color", "--no-log-prefix", "--since", "2m", "stroma").stdout.count("Stroma's device is running"))


{"prepare": prepare, "observe": observe}[sys.argv[1]]()
