#!/usr/bin/env python3
# oz-stroma-00 (throwaway), hypothesis 1: Stroma runs as @organyzm on v12 rooms @organyzm created before it.
# Run on the server as root, after switch.sh organyzm:  h1.py prepare  (Stroma stopped)  then switch.sh start, h1.py observe
import json, os, sys, time, urllib.parse
sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b  # noqa: E402

STATE = os.path.join(b.HOME, "state", "oz00-h1.json")
ME = "@organyzm:" + b.DOMAIN
DEV = "@organyzm_device:" + b.DOMAIN
AS = b.SECRETS["STROMA_AS_TOKEN"]
API = b.DAEMON + "/_stroma/v0"
TEMPLATE_PL = {  # Organyzm prod 520690b, core/matrix/organyzm_matrix/common.py
    "users": {}, "users_default": 0, "events_default": 0, "state_default": 100, "invite": 100, "kick": 100,
    "ban": 100, "redact": 100,
    "events": {"me.organyzm.execution": 100, "m.room.power_levels": 100, "m.room.name": 0, "m.room.topic": 0,
               "m.room.avatar": 0, "m.room.pinned_events": 0, "org.matrix.msc3401.call.member": 0},
    "notifications": {"room": 100}}


def enc(s):
    return urllib.parse.quote(s, safe="")


def out(tag, value):
    print("%s %s" % (tag, json.dumps(value, ensure_ascii=False)[:1500]), flush=True)


def asmx(method, path, body=None):
    return b.http(method, b.HS + "/_matrix/client/v3" + path, body, token=AS)


class P:
    def __init__(self, user):
        self.id = "@%s:%s" % (user, b.DOMAIN)
        s, body = b.http("POST", b.HS + "/_matrix/client/v3/login", {
            "type": "m.login.password", "identifier": {"type": "m.id.user", "user": user},
            "password": b.SECRETS["PASSWORD_" + user.upper()], "initial_device_display_name": "oz-stroma-00 h1"})
        self.token = body["access_token"]

    def mx(self, method, path, body=None):
        return b.http(method, b.HS + "/_matrix/client/v3" + path, body, token=self.token)

    def stroma(self):
        s, openid = self.mx("POST", "/user/%s/openid/request_token" % enc(self.id), {})
        s, body = b.http("POST", API + "/login/openid", openid)
        self.session = body.get("token")
        return s

    def call(self, action, body):
        return b.http("POST", API + "/actions/" + action, body, token=self.session, timeout=120)

    def send(self, room, text):
        return self.mx("PUT", "/rooms/%s/send/m.room.message/oz%f" % (enc(room), time.time()),
                       {"msgtype": "m.text", "body": text})

    def answers(self, room, sender):
        s, body = self.mx("GET", "/rooms/%s/messages?dir=b&limit=30" % enc(room))
        return [e for e in body.get("chunk", []) if e.get("sender") == sender and e.get("type") == "m.room.message"]

    def ask(self, room, text, sender=ME, timeout=60):
        before = {e["event_id"] for e in self.answers(room, sender)}
        self.send(room, text)
        def got():
            new = [e for e in self.answers(room, sender) if e["event_id"] not in before]
            return new[0]["content"].get("body") if new else None
        return b.wait_for(got, timeout, 1)


def state(room):
    s, body = asmx("GET", "/rooms/%s/state" % enc(room))
    return body.get("value", body) if isinstance(body, dict) else body


def pick(st, etype, key=""):
    for e in st if isinstance(st, list) else []:
        if e.get("type") == etype and e.get("state_key") == key:
            return e.get("content")
    return None


def prepare():
    alice, bob = P("alice"), P("bob")
    server = b.DOMAIN
    s, sp = asmx("POST", "/createRoom", {
        "room_version": "12", "preset": "private_chat", "name": "Essai Org (oz00)",
        "creation_content": {"type": "m.space", "me.organyzm.kind": "organization"},
        "power_level_content_override": TEMPLATE_PL, "invite": [alice.id, bob.id],
        "initial_state": [
            {"type": "m.room.join_rules", "state_key": "", "content": {"join_rule": "invite"}},
            {"type": "m.room.history_visibility", "state_key": "", "content": {"history_visibility": "shared"}},
            {"type": "m.room.guest_access", "state_key": "", "content": {"guest_access": "forbidden"}},
            {"type": "me.organyzm.identifier", "state_key": "", "content": {"id": "oz00a", "server": server}}]})
    out("CREATE space", [s, sp])
    space = sp["room_id"]
    s, di = asmx("POST", "/createRoom", {
        "room_version": "12", "preset": "private_chat", "name": "Essai Org — discussion (oz00)",
        "creation_content": {"me.organyzm.kind": "discussion", "me.organyzm.space_of": space},
        "power_level_content_override": TEMPLATE_PL,
        "initial_state": [
            {"type": "m.room.join_rules", "state_key": "",
             "content": {"join_rule": "restricted", "allow": [{"type": "m.room_membership", "room_id": space}]}},
            {"type": "m.room.history_visibility", "state_key": "", "content": {"history_visibility": "shared"}},
            {"type": "m.room.guest_access", "state_key": "", "content": {"guest_access": "forbidden"}},
            {"type": "m.space.parent", "state_key": space, "content": {"via": [server], "canonical": True}}]})
    out("CREATE discussion", [s, di])
    disc = di["room_id"]
    out("CHILD", asmx("PUT", "/rooms/%s/state/m.space.child/%s" % (enc(space), enc(disc)),
                      {"via": [server], "suggested": True}))
    s, ac = asmx("POST", "/createRoom", {
        "room_version": "12", "preset": "private_chat", "name": "Organyzm (compte d'Alice, oz00)",
        "creation_content": {"me.organyzm.kind": "account"}, "power_level_content_override": TEMPLATE_PL,
        "invite": [alice.id], "is_direct": True})
    out("CREATE account room", [s, ac])
    acc = ac["room_id"]
    for p in (alice, bob):
        out("JOIN space " + p.id, p.mx("POST", "/join/" + enc(space), {})[0])
        out("JOIN discussion " + p.id, p.mx("POST", "/join/" + enc(disc), {})[0])
    out("JOIN account alice", alice.mx("POST", "/join/" + enc(acc), {})[0])
    alice.send(disc, "message d'avant Stroma (oz00)")
    with open(STATE, "w") as fh:
        json.dump({"space": space, "disc": disc, "acc": acc}, fh)
    out("PREPARED", {"space": space, "disc": disc, "acc": acc})


def rows(sqltext):
    return b.sql(sqltext)


def observe():
    st = json.load(open(STATE))
    space, disc, acc = st["space"], st["disc"], st["acc"]
    time.sleep(5)
    out("HEALTHZ", b.http("GET", b.DAEMON + "/healthz")[1])
    out("CREATE events of the 3 rooms (sender, version)", [
        (pick(state(r), "m.room.create") or {}) for r in (space, disc, acc)])
    for r in (space, disc, acc):
        out("APPSERVICE_EVENTS " + r, rows("SELECT event_type, count(*) FROM appservice_event WHERE room_id=%s "
                                          "GROUP BY 1 ORDER BY 1" % b.q(r)))
    out("NODES before", rows("SELECT key, kind, room_id, room_origin FROM nodes WHERE room_id IN (%s,%s,%s)"
                             % (b.q(space), b.q(disc), b.q(acc))))
    alice, bob = P("alice"), P("bob")
    # 1. Alice's own direct message with @organyzm (like a new person): help, then adopt as she is (level 0)
    s, body = alice.mx("POST", "/createRoom", {"preset": "trusted_private_chat", "is_direct": True,
                                               "invite": [ME], "name": "Stroma"})
    dm = body.get("room_id")
    b.wait_for(lambda: (alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(dm), enc(ME)))[1] or {})
               .get("membership") == "join", 30, 0.5)
    out("DM help", (alice.ask(dm, "!help") or "")[:300])
    out("ACCOUNT ROOM !help (room created by @organyzm)", alice.ask(acc, "!help", timeout=20))
    out("ADOPT level 0", alice.ask(dm, "!adopt %s organization" % space))
    # 2. The operator (as @organyzm, the creator) lifts Alice to 100 in both rooms, Alice adopts
    for r in (space, disc):
        pl = pick(state(r), "m.room.power_levels")
        pl.setdefault("users", {})[alice.id] = 100
        out("PL alice=100 in " + r, asmx("PUT", "/rooms/%s/state/m.room.power_levels/" % enc(r), pl)[0])
    out("ADOPT level 100", alice.ask(dm, "!adopt %s organization" % space, timeout=90))
    time.sleep(5)
    out("NODES after adopt", rows("SELECT key, kind, room_id, room_origin FROM nodes WHERE room_id IN (%s,%s)"
                                  % (b.q(space), b.q(disc))))
    keys = rows("SELECT key FROM nodes WHERE room_id IN (%s,%s) ORDER BY room_id=%s DESC"
                % (b.q(space), b.q(disc), b.q(space))).split()
    for r in (space, disc):
        st_r = state(r)
        out("AFTER ADOPT state " + r, {"pl": pick(st_r, "m.room.power_levels"),
                                        "join_rules": pick(st_r, "m.room.join_rules"),
                                        "name": pick(st_r, "m.room.name"),
                                        "node": pick(st_r, b.http("GET", b.DAEMON + "/healthz")[1].get("event_ns", "") + ".node")})
    out("ROLES on adopted", rows("SELECT node, subject, role FROM role_grants WHERE node IN (SELECT key FROM nodes WHERE room_id IN (%s,%s))" % (b.q(space), b.q(disc))))
    alice.stroma(); bob.stroma()
    # 3. Bob member of the root by Stroma: adopted room -> Stroma does not manage members; Dan invited by hand stays
    root = keys[0] if keys else None
    out("GRANT bob member", alice.call("role.grant", {"node": root, "user": bob.id, "role": "member"}))
    alice.mx("POST", "/rooms/%s/invite" % enc(disc), {"user_id": "@dan:" + b.DOMAIN})
    out("INVITE dan by alice (level 100) in adopted disc", "sent")
    time.sleep(8)
    out("DAN in adopted disc", (alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(disc), enc("@dan:" + b.DOMAIN)))[1]
                                 or {}).get("membership"))
    # 4. A hand change in an adopted room: name; reconcile (restart) reports, does not fix
    alice.mx("PUT", "/rooms/%s/state/m.room.name/" % enc(space), {"name": "Renommée à la main"})
    with open(STATE, "w") as fh:
        json.dump({"space": space, "disc": disc, "acc": acc, "dm": dm, "keys": keys}, fh)
    time.sleep(3)
    out("FINDINGS adopted", b.sql("SELECT room_id, finding, left(detail,120), outcome FROM reconcile_findings WHERE room_id IN (%s,%s) ORDER BY id" % (b.q(space), b.q(disc))))
    out("OBSERVED", {"keys": keys, "dm": dm})


def created():
    """The same rooms read as created by Stroma (what oz-stroma-01 would import): origin switched in Postgres,
    then the daemon restarted (reconciliation at start) -- run after: switch.sh stop; h1.py created; switch.sh start; h1.py after"""
    st = json.load(open(STATE))
    out("SET created", b.sql("UPDATE nodes SET room_origin='created' WHERE room_id IN (%s,%s) RETURNING key"
                             % (b.q(st["space"]), b.q(st["disc"]))))


def after():
    st = json.load(open(STATE))
    time.sleep(15)
    for r in (st["space"], st["disc"]):
        st_r = state(r)
        out("AFTER CREATED state " + r, {"pl": pick(st_r, "m.room.power_levels"),
                                          "join_rules": pick(st_r, "m.room.join_rules"),
                                          "name": pick(st_r, "m.room.name")})
    out("FINDINGS", b.sql("SELECT room_id, finding, left(detail,120), outcome FROM reconcile_findings WHERE room_id IN (%s,%s) ORDER BY id" % (b.q(st["space"]), b.q(st["disc"]))))
    alice = P("alice")
    dan = "@dan:" + b.DOMAIN
    out("DAN membership in disc now", (alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(st["disc"]), enc(dan)))[1] or {}).get("membership"))
    alice.mx("POST", "/rooms/%s/invite" % enc(st["disc"]), {"user_id": dan})
    time.sleep(8)
    out("DAN invited again by alice, after created", (alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(st["disc"]), enc(dan)))[1] or {}).get("membership"))
    out("JOURNAL", [l for l in b.dc("logs", "--no-color", "--no-log-prefix", "--since", "3m", "stroma").stdout.splitlines()
                    if "reconcil" in l or "fixed" in l or "removed" in l or "power_levels" in l][-15:])


if __name__ == "__main__":
    {"prepare": prepare, "observe": observe, "created": created, "after": after}[sys.argv[1]]()
