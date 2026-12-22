#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""CHANNELS series of the Stroma test bench (stroma-20-canaux). Runs on the server, as root, through
bench/run.sh --series channels (which holds the bench lock). The fake channels of the daemon ([channels] of
config/stroma.toml.in: "fake", posting under people's names and editing; "fakehost", with hosts, private places and
its own sign-in) are driven through their routes on the loopback port: the series puts events of the outside in and
reads what the connector did there. The logic is the trunk's, the same for Discord and Signal.

Alice owns the run's organisation, Bob is a member, Carla and Dan have no role, Eve plays the agent every node calls.
  K1  Alice links her account (private "link" -> one-time link -> sign-in at MAS -> identity.bind, confirmed from her
      device): the device "Fake (connector)" is in her list; later her messages are written by her (sender @alice)
  K2  !relier by Bob (linked, no right to manage): no node offered, a link refused; by Alice: the node chosen, linked,
      announced in the place and in the room
  K3  a node of an encrypted kind: channel.link refused
  K4  someone not linked writes: a guest of Stroma's namespace, role guest, nothing more; calling the agent: "link your
      account", the agent not called (no mention, the call neutralized)
  K5  "@agent" from the place (Bob, linked): the agent is mentioned; its answer and its edits come back as one message
      edited in place (with edit), or only its last state once (without edit, the author as a prefix)
  K6  a private conversation with the connector: in Alice's own space (myspace) of the organisation she chose (!org),
      the agent called without a mention
  K7  channel.unlink and an archived node: announced on both sides, the connector leaves, nothing more is copied;
      identity.unbind: the device is gone
  K8  an entry: filtered (approved) where the connector administers the place, declared where it does not (4c)
  K10 linking private only: "!link" in a place answered there, no link sent; "!lier" in private: a link, in French
  K12 presence in private: the message read, "writing…" until the agent's answer is back, then stopped; what Alice
      writes in her own space from Matrix comes back to her in private, prefixed, once (her message from outside never)
  K11 presence in a place: read receipts; "writing…" renewed while the agent works, stopped at its answer; none for a
      message that does not call the agent, nor for a guest's call
  K9  a host attached by the installation (fakehost: the install's way back), Carla links by the service's sign-in; a
      place made for a node is private: only the linked members see it; their role revoked, they no longer do
  K13 (oz-confirmations) a call of level server Eve (MCP) asks for Alice: put to her in private; « yes » decides it, 👎 on
      the question refuses another; her own space keeps the trace
  K14 a call of level device: the question says where to decide; her « yes » refused; her session refused
  K15 always allow here from her session: the next call runs at once, listed, taken back, held again
  K16 a message with three buttons in a linked place: « Reply A, B or C »; a choice is a poll response; another answer
      a message
  K17 the Signal adapter against a fake signal-cli judging edits as Signal-iOS (bench/fakes/signal-cli): an agent's
      answer changed four times in private is one message, each edit naming the revision before it, none refused

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/channels-last.json.
"""
import html
import html.parser
import http.cookiejar
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import devices  # noqa: E402
import graph as g  # noqa: E402

RUN = b.RUN_ID
FAKE = b.DAEMON + "/_stroma/channels/fake"
TOKEN = b.SECRETS.get("STROMA_CHANNELS_FAKE_TOKEN", "")
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": detail if not ok else ""})
    print("%s %-3s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:400]) if detail and not ok else ""),
          flush=True)
    return ok


def fake(method, path, body=None):
    url = FAKE + path
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, method=method,
                                 headers={"Content-Type": "application/json", "Authorization": "Bearer " + TOKEN})
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, {"text": e.read()[:300].decode("utf-8", "replace")}


def inject(account, ev):
    return fake("POST", "/%s/inject" % account, ev)


def ops(account, since=0):
    return fake("GET", "/%s/ops?since=%d" % (account, since))[1].get("ops", [])


def last_seq(account):
    o = ops(account)
    return o[-1]["seq"] if o else 0


def wait_op(account, since, pred, timeout=60):
    return b.wait_for(lambda: next((o for o in ops(account, since) if pred(o)), None), timeout, 1.0)


def user(ext, name):
    return {"id": ext, "name": name}


def say(account, place, author, text, mid=None):
    return inject(account, {"type": "message", "place": place, "id": mid or "m%s%f" % (RUN, time.time()), "author": author,
                            "text": text})


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


class Forms(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.forms, self.cur = [], None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "form":
            self.cur = {"action": a.get("action"), "method": (a.get("method") or "get").lower(), "inputs": {},
                        "password": False, "buttons": []}
            self.forms.append(self.cur)
        elif self.cur is not None and tag == "input" and a.get("name"):
            if a.get("type") == "password":
                self.cur["password"] = True
            if a.get("type") not in ("checkbox", "radio", "submit") or a.get("checked") is not None:
                self.cur["inputs"][a["name"]] = a.get("value") or ""
        elif self.cur is not None and tag == "button" and a.get("name"):
            self.cur["buttons"].append((a["name"], a.get("value") or ""))

    def handle_endtag(self, tag):
        if tag == "form":
            self.cur = None


def browse(url, who, password):
    """A browser: follows redirects and forms (Stroma's button, MAS's sign-in and consent) until a page without a
    form; its status, its text and the trail."""
    jar = http.cookiejar.CookieJar()
    op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)
    method, data, trail = "GET", None, []
    for _ in range(20):
        body = None if data is None else urllib.parse.urlencode(data).encode()
        req = urllib.request.Request(url, data=body, method=method)
        if body is not None:
            req.add_header("Content-Type", "application/x-www-form-urlencoded")
        try:
            with op.open(req, timeout=60) as r:
                s, hd, text = r.status, r.headers, r.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            s, hd, text = e.code, e.headers, e.read().decode("utf-8", "replace")
        trail.append("%s %s %s" % (method, s, url.split("?")[0][-50:]))
        if s in (301, 302, 303, 307, 308):
            url, method, data = urllib.parse.urljoin(url, hd.get("Location", "")), "GET", None
            continue
        if s == 200 and "<form" in text and "/_stroma/channels/connect/" not in url:
            p = Forms()
            p.feed(text)
            forms = [f for f in p.forms if f["method"] == "post" and "logout" not in (f["action"] or "")]
            form = next((f for f in forms if f["password"]), None) or (forms[0] if forms else None)
            if form:
                fields = dict(form["inputs"])
                if "username" in fields or form["password"]:
                    fields["username"] = who
                if form["password"]:
                    fields["password"] = password
                if form["buttons"]:
                    fields.setdefault(*form["buttons"][0])
                method, url, data = "POST", urllib.parse.urljoin(url, html.unescape(form["action"] or url)), fields
                continue
        return s, text, trail
    return 0, "", trail


def link_person(person, ext, name, account="fake"):
    """The person writes "link" to the connector in private, opens the link, signs in, confirms from her device."""
    since = last_seq(account)
    inject(account, {"type": "message", "place": None, "id": "l%s%s" % (RUN, ext), "author": user(ext, name), "text": "lier"})
    dm = wait_op(account, since, lambda o: o.get("op") == "direct" and o.get("user") == ext and "/_stroma/channels/link/" in o.get("text", ""))
    if not dm:
        return {"step": "no link", "ops": ops(account, since)}
    url = re.search(r"https://\S+/_stroma/channels/link/\S+", dm["text"]).group(0)
    s, text, trail = browse(url, person.user, b.password(person.user))
    call = re.search(r"<!-- call:([^ ]+) -->", text)
    out = {"status": s, "trail": trail, "call": call.group(1) if call else None}
    if s == 202 and call:
        out["decided"] = devices.decide(person, [call.group(1)])
    return out


def identities(person):
    s, body = person.api("GET", "/channels/identities")
    return body.get("identities", []) if s == 200 else []


def devices_of(person):
    s, body = person.mx("GET", "/devices")
    return [d.get("display_name") for d in body.get("devices", [])] if s == 200 else []


def connector_devices(person):
    """The IDs of the person's devices of the connector (display name \"<Channel> (connector)\")."""
    s, body = person.mx("GET", "/devices")
    return {d.get("device_id") for d in body.get("devices", []) if "(connector)" in (d.get("display_name") or "")} \
        if s == 200 else set()


def messages(person, room, n=50):
    s, body = person.mx("GET", "/rooms/%s/messages?dir=b&limit=%d" % (g.enc(room), n))
    return body.get("chunk", []) if s == 200 else []


def find_event(person, room, pred, timeout=60):
    return b.wait_for(lambda: next((e for e in messages(person, room) if pred(e)), None), timeout, 1.5)


def connect_token(account, since, ext):
    dm = wait_op(account, since, lambda o: o.get("op") == "direct" and o.get("user") == ext and "/_stroma/channels/connect/" in o.get("text", ""))
    if not dm:
        return None
    return re.search(r"/_stroma/channels/connect/(\S+)", dm["text"]).group(1)


def sig(method, path, body=None):
    """The bench's fake signal-cli (K17), driven through its control port inside its container."""
    args = ["exec", "-T", "fake-signal-cli", "python3", "/app/fake.py", "ctl", method, path]
    if body is not None:
        args.append(json.dumps(body))
    try:
        return json.loads(b.dc(*args).stdout or "{}")
    except Exception as e:  # noqa: BLE001
        return {"error": str(e)}


def sig_ops(since=0):
    return sig("GET", "/ops?since=%d" % since).get("ops", [])


def sig_last():
    o = sig_ops()
    return o[-1]["seq"] if o else 0


def sig_wait(since, pred, timeout=60):
    return b.wait_for(lambda: next((o for o in sig_ops(since) if pred(o)), None), timeout, 1.0)


def sig_dm(o, aci, needle):
    p = o.get("params") or {}
    return o.get("method") == "send" and p.get("recipient") == [aci] and needle in p.get("message", "")


def link_signal(person, aci, name):
    """The person writes "link" to the Signal account in private, opens the link, signs in, confirms from her device."""
    since = sig_last()
    sig("POST", "/inject", {"source": aci, "name": name, "text": "lier"})
    dm = sig_wait(since, lambda o: sig_dm(o, aci, "/_stroma/channels/link/"))
    if not dm:
        return {"step": "no link", "ops": sig_ops(since)}
    url = re.search(r"https://\S+/_stroma/channels/link/\S+", dm["params"]["message"]).group(0)
    s, text, trail = browse(url, person.user, b.password(person.user))
    call = re.search(r"<!-- call:([^ ]+) -->", text)
    out = {"status": s, "trail": trail, "call": call.group(1) if call else None}
    if s == 202 and call:
        out["decided"] = devices.decide(person, [call.group(1)])
    return out


def main():
    alice, bob, carla, eve = g.Person("alice"), g.Person("bob"), g.Person("carla"), g.Person("eve")
    A, B, C = user("a-" + RUN, "Alice F"), user("b-" + RUN, "Bob F"), user("c-" + RUN, "Carla F")
    GUEST = user("g-" + RUN, "Gina")
    place = "pl-" + RUN
    facts = {}
    try:
        # Identities of earlier runs end first (each run links new outside accounts).
        for p_ in (alice, bob, carla):
            p_.call("identity.unbind", {"channel": "fake"})
        alice.call("identity.unbind", {"channel": "signal"})
        org = g.create(alice, "Channels %s" % RUN, "organization")
        site = g.create(alice, "Site %s" % RUN, "project", org)
        s, out = alice.call("role.grant", {"node": org, "user": bob.id, "role": "member"})
        if s != 200:
            raise RuntimeError("set-up: %s %s" % (s, out))
        site_room = g.room_of(alice, site)
        g.accept(alice, site_room)

        # K1: Alice links her account (a device of the connector left by an interrupted earlier run is not this run's).
        stale = connector_devices(alice)
        k1 = link_person(alice, A["id"], A["name"])
        mine = identities(alice)
        dev = devices_of(alice)
        check("K1", "Alice links her account: one-time link, sign-in at MAS, identity.bind confirmed from her device; the device "
              "\"Fake (connector)\" is in her list",
              any(i.get("external_id") == A["id"] and i.get("platform") == "fake" for i in mine) and "Fake (connector)" in dev,
              {"flow": k1, "identities": mine, "devices": dev})
        facts["k1"] = k1

        # K2: Bob links too; !relier by Bob (no right to manage), then by Alice.
        k2b = link_person(bob, B["id"], B["name"])
        fake("POST", "/fake/place", {"place": place, "members": [A, B, GUEST], "admin": False})
        since = last_seq("fake")
        inject("fake", {"type": "added", "place": place, "name": "#site", "admin": False})
        hello = wait_op("fake", since, lambda o: o.get("op") == "send" and o.get("place") == place)
        since = last_seq("fake")
        say("fake", place, B, "!relier")
        tok_b = connect_token("fake", since, B["id"])
        s_b, choice_b = b.http("GET", b.DAEMON + "/_stroma/v0/channels/connect/%s" % tok_b) if tok_b else (0, {})
        s_bp, post_b = b.http("POST", b.DAEMON + "/_stroma/v0/channels/connect/%s" % tok_b, {"node": site}) if tok_b else (0, {})
        since = last_seq("fake")
        say("fake", place, A, "!connect")
        tok_a = connect_token("fake", since, A["id"])
        s_a, choice_a = b.http("GET", b.DAEMON + "/_stroma/v0/channels/connect/%s" % tok_a) if tok_a else (0, {})
        offered = [n.get("id") for n in choice_a.get("nodes", [])]
        outsiders = next((n.get("outsiders") for n in choice_a.get("nodes", []) if n.get("id") == site), None)
        s_ap, post_a = b.http("POST", b.DAEMON + "/_stroma/v0/channels/connect/%s" % tok_a, {"node": site}) if tok_a else (0, {})
        told = wait_op("fake", since, lambda o: o.get("op") == "send" and o.get("place") == place and "Site" in o.get("text", ""))
        notice = find_event(alice, site_room, lambda e: e.get("sender") == b.STROMA and "connected to" in (e.get("content") or {}).get("body", ""))
        check("K2", "!relier by Bob (linked, no right to manage): no node offered, linking refused; by Alice: the node offered "
              "with who would see it without being a member, linked, announced in the place and in the room",
              bool(hello) and k2b.get("status") == 202 and s_b == 200 and choice_b.get("nodes") == [] and s_bp == 403
              and s_a == 200 and site in offered and outsiders == ["Gina"] and s_ap == 200 and bool(told) and bool(notice),
              {"bob": k2b, "choice_b": choice_b, "post_b": [s_bp, post_b], "choice_a": choice_a, "post_a": [s_ap, post_a],
               "told": told, "notice": bool(notice), "hello": hello})
        # Alice's message, written by her.
        say("fake", place, A, "hello from outside %s" % RUN)
        by_alice = find_event(alice, site_room, lambda e: (e.get("content") or {}).get("body") == "hello from outside %s" % RUN)
        facts["k1_signed"] = by_alice and by_alice.get("sender")

        # K3: an encrypted node is never linked.
        vault = g.create(alice, "Vault %s" % RUN, "vault", org)
        s3, o3 = alice.call("channel.link", {"node": vault, "channel": "fake", "place": "pv-" + RUN})
        check("K3", "a node of an encrypted kind: channel.link refused", s3 >= 400 and "encrypted" in json.dumps(o3), [s3, o3])

        # K4: a guest; calling the agent.
        say("fake", place, GUEST, "hi from a guest %s" % RUN)
        gev = find_event(alice, site_room, lambda e: (e.get("content") or {}).get("body") == "hi from a guest %s" % RUN)
        gid = gev.get("sender") if gev else ""
        role = b.sql("SELECT role FROM role_grants WHERE node = %s AND subject = %s" % (b.q(site.split("~")[-1]), b.q(gid))) if gid else ""
        since = last_seq("fake")
        say("fake", place, GUEST, "@agent what is this %s" % RUN)
        told4 = wait_op("fake", since, lambda o: o.get("op") == "direct" and o.get("user") == GUEST["id"] and "link" in o.get("text", "").lower())
        call4 = find_event(alice, site_room, lambda e: "what is this %s" % RUN in (e.get("content") or {}).get("body", ""))
        c4 = (call4 or {}).get("content") or {}
        check("K4", "someone not linked: a guest of Stroma's namespace with the role guest only; calling the agent: told to link, "
              "the agent not called (no mention, the call neutralized)",
              gid.startswith("@stroma_ch_fake_") and role == "guest" and bool(told4)
              and (c4.get("m.mentions") or {}).get("user_ids") == [] and "@agent" not in c4.get("body", "x@agent"),
              {"guest": gid, "role": role, "told": told4, "content": c4})

        # K10: linking in a place of several people answered by a word to write in private, no link; in private, a link.
        since = last_seq("fake")
        say("fake", place, GUEST, "!link")
        said10 = wait_op("fake", since, lambda o: o.get("op") == "send" and o.get("place") == place
                         and "in private instead" in o.get("text", ""), 20)
        leaked10 = any("cht_" in (o.get("text") or "") for o in ops("fake", since))
        since = last_seq("fake")
        say("fake", None, GUEST, "!lier")
        dm10 = wait_op("fake", since, lambda o: o.get("op") == "direct" and o.get("user") == GUEST["id"]
                       and "/_stroma/channels/link/cht_" in o.get("text", "") and "Ouvrez ce lien" in o.get("text", ""), 20)
        check("K10", "link_private_only: \"!link\" in a place answered there (do it in private), no link sent; \"!lier\" in "
              "private: a one-time link, in French", bool(said10) and not leaked10 and bool(dm10),
              {"said": (said10 or {}).get("text"), "leaked": leaked10, "dm": (dm10 or {}).get("text")})

        # K5: the agent called from the place; its answer and edits.
        s, out = alice.call("role.grant", {"node": site, "user": eve.id, "role": "member"})
        g.accept(eve, site_room)
        since = last_seq("fake")
        say("fake", place, B, "@agent summarize %s" % RUN)
        call5 = find_event(alice, site_room, lambda e: "summarize %s" % RUN in (e.get("content") or {}).get("body", ""))
        c5 = (call5 or {}).get("content") or {}

        def answer(text, edits):
            s, r = eve.mx("PUT", "/rooms/%s/send/m.room.message/k5%s%f" % (g.enc(site_room), RUN, time.time()),
                          {"msgtype": "m.text", "body": text})
            ev = r.get("event_id")
            for e in edits:
                eve.mx("PUT", "/rooms/%s/send/m.room.message/k5e%s%f" % (g.enc(site_room), RUN, time.time()),
                       {"msgtype": "m.text", "body": "* " + e, "m.new_content": {"msgtype": "m.text", "body": e},
                        "m.relates_to": {"rel_type": "m.replace", "event_id": ev}})
                time.sleep(0.3)
            return ev
        answer("Working %s" % RUN, ["Step %s" % RUN, "Done %s" % RUN])
        sent = wait_op("fake", since, lambda o: o.get("op") == "send" and ("Working %s" % RUN) in o.get("text", ""))
        edited = b.wait_for(lambda: [o for o in ops("fake", since) if o.get("op") == "edit" and o.get("id") == (sent or {}).get("id")
                                     and o.get("text") == "Done %s" % RUN], 30, 1.0)
        ok_edit = bool(sent) and (sent.get("as_user") or {}).get("name") and bool(edited)
        # Without edits: only the last state, once, the author as a prefix.
        fake("POST", "/fake/caps", {"impersonate": False, "edit": False, "coalesce_ms": 3000})
        since = last_seq("fake")
        say("fake", place, B, "@agent again %s" % RUN)
        find_event(alice, site_room, lambda e: "again %s" % RUN in (e.get("content") or {}).get("body", ""))
        answer("Working2 %s" % RUN, ["Done2 %s" % RUN])
        time.sleep(6)
        o5 = [o for o in ops("fake", since) if RUN in o.get("text", "") and ("Working2" in o.get("text", "") or "Done2" in o.get("text", ""))]
        fake("POST", "/fake/caps", {"impersonate": True, "edit": True})
        ok_last = len(o5) == 1 and o5[0].get("op") == "send" and o5[0].get("text", "").startswith("**") and "Done2" in o5[0]["text"]
        check("K5", "\"@agent\" from the place: the agent mentioned; with edit its answer comes back once, edited in place; "
              "without edit only its last state, once, the author as a prefix",
              (c5.get("m.mentions") or {}).get("user_ids") == [eve.id] and (call5 or {}).get("sender") == bob.id and ok_edit and ok_last,
              {"content": c5, "sender": (call5 or {}).get("sender"), "sent": sent, "edited": edited, "no_edit": o5})

        # K6: the private conversation, in Alice's own space of the chosen organisation.
        mine6 = g.create(alice, "Mine %s" % RUN, "myspace", org)
        my_room = g.room_of(alice, mine6)
        g.accept(alice, my_room)
        since = last_seq("fake")
        inject("fake", {"type": "message", "place": None, "id": "o%s" % RUN, "author": A, "text": "!org Channels %s" % RUN})
        org_set = wait_op("fake", since, lambda o: o.get("op") == "direct" and o.get("user") == A["id"])
        inject("fake", {"type": "message", "place": None, "id": "p%s" % RUN, "author": A, "text": "plan my week %s" % RUN})
        pev = find_event(alice, my_room, lambda e: (e.get("content") or {}).get("body") == "plan my week %s" % RUN)
        pc = (pev or {}).get("content") or {}
        check("K6", "a private conversation with the connector: in Alice's own space of the organisation she chose (!org), "
              "written by her, the agent called without a mention",
              bool(org_set) and (pev or {}).get("sender") == alice.id and (pc.get("m.mentions") or {}).get("user_ids") == [eve.id],
              {"org": org_set, "event": pev})

        # K12: the private conversation with an account whose own kind of space is `private` (fakeown: a private space under
        # Alice's myspace, Eve let in): read, "writing…" until the agent's answer is back in private; what Alice writes there
        # from Matrix comes back to her in private, prefixed, once (never her message from outside).
        own12 = g.create(alice, "Own %s" % RUN, "private", mine6)
        own_room = g.room_of(alice, own12)
        g.accept(alice, own_room)
        s12, o12 = alice.call("role.grant", {"node": own12, "user": eve.id, "role": "member"})
        g.accept(eve, own_room)
        since = last_seq("fakeown")
        q12 = "q%s" % RUN
        inject("fakeown", {"type": "message", "place": None, "id": q12, "author": A, "text": "remind me %s" % RUN})
        read12 = wait_op("fakeown", since, lambda o: o.get("op") == "read" and o.get("id") == q12 and o.get("place") is None)
        on12 = wait_op("fakeown", since, lambda o: o.get("op") == "typing" and o.get("user") == A["id"] and o.get("on") is True
                       and o.get("place") is None)
        in12 = find_event(alice, own_room, lambda e: (e.get("content") or {}).get("body") == "remind me %s" % RUN)
        se, re_ = eve.mx("PUT", "/rooms/%s/send/m.room.message/k12%s%f" % (g.enc(own_room), RUN, time.time()),
                         {"msgtype": "m.text", "body": "Reminder set %s" % RUN})
        back12 = wait_op("fakeown", since, lambda o: o.get("op") == "direct" and o.get("user") == A["id"]
                         and ("Reminder set %s" % RUN) in o.get("text", ""), 40)
        off12 = wait_op("fakeown", since, lambda o: o.get("op") == "typing" and o.get("user") == A["id"] and o.get("on") is False, 30)
        after = (off12 or {}).get("seq", 0) > (back12 or {}).get("seq", 1 << 60)
        alice.mx("PUT", "/rooms/%s/send/m.room.message/k12a%s%f" % (g.enc(own_room), RUN, time.time()),
                 {"msgtype": "m.text", "body": "from the app %s" % RUN})
        app12 = wait_op("fakeown", since, lambda o: o.get("op") == "direct" and o.get("user") == A["id"]
                        and ("from the app %s" % RUN) in o.get("text", ""), 30)
        time.sleep(4)
        dm12 = [o.get("text", "") for o in ops("fakeown", since) if o.get("op") == "direct" and o.get("user") == A["id"]]
        prefixed = bool(app12) and app12.get("text", "").split("from the app")[0] in ("You (app): ", "Vous (appli) : ")
        once = sum(1 for t in dm12 if ("from the app %s" % RUN) in t) == 1 and not any(("remind me %s" % RUN) in t for t in dm12)
        check("K12", "a private message: read, \"writing…\" until the agent's answer is back in private, then stopped; what she "
              "writes in her own space from Matrix comes back to her in private, prefixed, once; her message from outside never",
              bool(read12) and bool(on12) and bool(in12) and bool(back12) and after and prefixed and once,
              {"grant": [s12, o12], "eve": se, "read": read12, "on": on12, "in": bool(in12), "back": back12, "off": off12,
               "app": app12, "dm": dm12[-5:]})

        # K17 (oz-fix-signal-edition): the Signal adapter itself against a fake signal-cli that judges edits as Signal-iOS
        # does (an edit naming an older revision than the latest is refused). Alice links her Signal account, writes in
        # private (the account's own kind is `private`, as fakeown: her private space of K12, where Eve is let in); Eve's
        # answer changes four times: one message, each edit naming the revision before it, all accepted, the last state
        # visible, no second message.
        SA = "aci-a-" + RUN
        up17 = b.wait_for(lambda: sig("GET", "/ops?since=0").get("clients"), 90, 2.0)
        k17 = link_signal(alice, SA, "Alice S") if up17 else {"step": "the adapter is not connected to the fake"}
        since17 = sig_last()
        sig("POST", "/inject", {"source": SA, "name": "Alice S", "text": "!org Channels %s" % RUN})
        org17 = sig_wait(since17, lambda o: o.get("method") == "send" and (o.get("params") or {}).get("recipient") == [SA])
        sig("POST", "/inject", {"source": SA, "name": "Alice S", "text": "status please %s" % RUN})
        in17 = find_event(alice, own_room, lambda e: (e.get("content") or {}).get("body") == "status please %s" % RUN)
        since17 = sig_last()
        s17, r17 = eve.mx("PUT", "/rooms/%s/send/m.room.message/k17%s%f" % (g.enc(own_room), RUN, time.time()),
                          {"msgtype": "m.text", "body": "⏳ Working %s" % RUN})
        ev17 = r17.get("event_id")
        first17 = sig_wait(since17, lambda o: sig_dm(o, SA, "Working %s" % RUN) and "editTimestamp" not in o["params"], 30)
        states = ["⏳ Step one %s" % RUN, "⏳ Step two %s" % RUN, "⏳ Step three %s" % RUN, "✅ Done %s" % RUN]
        for st in states:
            eve.mx("PUT", "/rooms/%s/send/m.room.message/k17e%s%f" % (g.enc(own_room), RUN, time.time()),
                   {"msgtype": "m.text", "body": "* " + st, "m.new_content": {"msgtype": "m.text", "body": st},
                    "m.relates_to": {"rel_type": "m.replace", "event_id": ev17}})
            sig_wait(since17, lambda o: sig_dm(o, SA, st), 30)
        done17 = sig_wait(since17, lambda o: sig_dm(o, SA, "Done %s" % RUN), 40)
        time.sleep(3)
        o17 = [o for o in sig_ops(since17) if o.get("method") == "send" and (o.get("params") or {}).get("recipient") == [SA]]
        edits17 = [o for o in o17 if "editTimestamp" in o["params"]]
        fresh17 = [o for o in o17 if "editTimestamp" not in o["params"]]
        orig17 = ((first17 or {}).get("result") or {}).get("timestamp")
        chain = [orig17] + [(o.get("result") or {}).get("timestamp") for o in edits17[:-1]]
        shown = sig("GET", "/messages").get("messages", {}).get(str(orig17), {})
        check("K17", "Signal (fake signal-cli judging edits as Signal-iOS): an agent's answer changed four times is one message "
              "in private, each edit naming the revision before it, none refused, its last state shown, no second message",
              bool(up17) and k17.get("status") == 202 and bool(org17) and bool(in17) and s17 == 200 and bool(first17)
              and bool(done17) and len(edits17) >= 2 and not any("error" in o for o in edits17)
              and [o["params"]["editTimestamp"] for o in edits17] == chain and len(fresh17) == 1
              and ("Done %s" % RUN) in shown.get("text", ""),
              {"link": k17, "org": bool(org17), "in": bool(in17), "first": first17, "edits": edits17, "fresh": fresh17,
               "shown": shown})

        # K11: a place: read receipts for what is taken in, "writing…" renewed while the agent works, stopped at its answer;
        # refused: a message that does not call the agent, or a guest calling it: read, no "writing…".
        fake("POST", "/fake/caps", {"impersonate": True, "edit": True, "typing": True, "read_receipts": True})
        since = last_seq("fake")
        m11 = "k11%s" % RUN
        say("fake", place, B, "@agent presence %s" % RUN, m11)
        read11 = wait_op("fake", since, lambda o: o.get("op") == "read" and o.get("id") == m11 and o.get("author") == B["id"])
        on11 = wait_op("fake", since, lambda o: o.get("op") == "typing" and o.get("place") == place and o.get("on") is True)
        time.sleep(10)
        renewed = len([o for o in ops("fake", since) if o.get("op") == "typing" and o.get("place") == place and o.get("on") is True]) >= 2
        answer("Presence %s" % RUN, [])
        off11 = wait_op("fake", since, lambda o: o.get("op") == "typing" and o.get("place") == place and o.get("on") is False, 30)
        since2 = last_seq("fake")
        m11b = "k11b%s" % RUN
        say("fake", place, B, "just saying %s" % RUN, m11b)
        say("fake", place, GUEST, "@agent hello %s" % RUN)
        read11b = wait_op("fake", since2, lambda o: o.get("op") == "read" and o.get("id") == m11b)
        time.sleep(4)
        quiet11 = not any(o.get("op") == "typing" for o in ops("fake", since2))
        fake("POST", "/fake/caps", {"impersonate": True, "edit": True})
        check("K11", "a place: each message taken in read; \"@agent\" by a linked member: \"writing…\" renewed while the agent "
              "works, stopped at its answer; refused: no \"writing…\" for a message without the call, nor for a guest's call",
              bool(read11) and bool(on11) and renewed and bool(off11) and bool(read11b) and quiet11,
              {"read": read11, "on": on11, "renewed": renewed, "off": off11, "read_b": read11b, "quiet": quiet11})

        # K8: entries, filtered or declared.
        p_admin, p_plain = "pa-" + RUN, "pp-" + RUN
        for p_, adm, name in ((p_admin, True, "Entries"), (p_plain, False, "Entries2")):
            fake("POST", "/fake/place", {"place": p_, "members": [A], "admin": adm})
            alice.call("channel.link", {"node": g.create(alice, "%s %s" % (name, RUN), "project", org), "channel": "fake", "place": p_})
        since = last_seq("fake")
        X, Y = user("x-" + RUN, "Xavier"), user("y-" + RUN, "Yann")
        inject("fake", {"type": "join_request", "place": p_admin, "user": X})
        inject("fake", {"type": "joined", "place": p_plain, "user": Y})
        approved = wait_op("fake", since, lambda o: o.get("op") == "approve_join" and o.get("user") == X["id"] and o.get("accept") is True)
        time.sleep(3)
        not_y = not any(o.get("op") == "approve_join" and o.get("user") == Y["id"] for o in ops("fake", since))
        how = lambda ext: b.sql("SELECT coalesce(string_agg(output->>'how', ','), '') FROM action_calls WHERE action = 'channel.admit' "
                                "AND input->>'external_id' = %s" % b.q(ext))
        check("K8", "an entry: approved through channel.admit where the connector administers the place (filtered), only "
              "declared where it does not (4c)",
              bool(approved) and not_y and how(X["id"]) == "filtered" and how(Y["id"]) == "declared",
              {"approved": approved, "x": how(X["id"]), "y": how(Y["id"])})

        # K9: a host by the installation, Carla links by the service's sign-in, a private place follows the members.
        host = "H-" + RUN
        s, inst = alice.api("POST", "/channels/fakehost/install", {"node": org})
        url = (inst or {}).get("url", "")
        s9, text9, trail9 = browse(url + "&" + urllib.parse.urlencode({"as": A["id"], "host": host, "token": TOKEN}), "alice",
                                   b.password("alice")) if url else (0, "", [])
        hosts = b.sql("SELECT node_key FROM channel_hosts WHERE channel = 'fakehost' AND host = %s" % b.q(host))
        s, ci = carla.api("POST", "/channels/fakehost/identity")
        curl = (ci or {}).get("url", "")
        sc, textc, trailc = browse(curl + "&" + urllib.parse.urlencode({"as": C["id"], "name": C["name"], "token": TOKEN}), "carla",
                                   b.password("carla")) if curl else (0, "", [])
        callc = re.search(r"<!-- call:([^ ]+) -->", textc)
        if sc == 202 and callc:
            devices.decide(carla, [callc.group(1)])
        carla_linked = any(i.get("external_id") == C["id"] for i in identities(carla))
        team = g.create(alice, "Studio %s" % RUN, "team", org)
        logo = g.create(alice, "Logo %s" % RUN, "project", team)
        since = last_seq("fakehost")
        s, made = alice.call("channel.create_place", {"node": logo, "channel": "fakehost"})
        mo = (made or {}).get("output") or {}
        p9 = mo.get("place")
        first = wait_op("fakehost", since, lambda o: o.get("op") == "acl" and o.get("place") == p9)
        allowed1 = (first or {}).get("allowed")
        since = last_seq("fakehost")
        alice.call("role.revoke", {"node": org, "user": bob.id})
        later = b.wait_for(lambda: next((o for o in ops("fakehost", since) if o.get("op") == "acl" and o.get("place") == p9
                                         and B["id"] not in o.get("allowed", [])), None), 90, 2.0)
        check("K9", "a host attached by the installation's way back; Carla links by the service's sign-in; a place made for a "
              "node is private, in the category of its team: only the linked members see it (Carla, linked without a role, "
              "does not); Bob's role revoked, he no longer does",
              s9 == 200 and hosts == org.split("~")[-1] and carla_linked and mo.get("private") is True
              and mo.get("group") == "Studio %s" % RUN and mo.get("host") == host
              and sorted(allowed1 or []) == sorted([A["id"], B["id"]]) and bool(later),
              {"install": [s9, trail9, text9[-200:]], "hosts": hosts, "carla": [sc, trailc], "made": made, "acl1": allowed1,
               "later": later})
        alice.call("role.grant", {"node": org, "user": bob.id, "role": "member"})

        # K13-K15 (oz-confirmations): questions in the private conversation, levels of agreement, always allow here,
        # buttons. Eve (agent, MCP) asks for Alice outside the delegation Alice gave her: held for Alice.
        import mcp as m  # noqa: E402 - the MCP series' client
        node13 = g.create(alice, "Ask %s" % RUN, "project", org)
        devices.send(alice, [{"action": "delegation.grant",
                              "input": {"agent": eve.id, "node": node13, "actions": ["space.create"]}}])
        _, _, te = m.exchange(eve)
        agent13 = m.Mcp((te or {}).get("access_token", ""))
        agent13.init()

        def eve_asks(action, inp):
            r_, err_, _ = agent13.call("call_action", {"action": action, "on_behalf_of": alice.id, "input": inp})
            return r_ if not err_ else {"error": r_}

        def asked(since_, timeout=60):
            return b.wait_for(lambda: [o for o in ops("fake", since_) if o.get("op") == "direct" and o.get("user") == A["id"]]
                              if any(o.get("op") == "direct" and o.get("user") == A["id"] for o in ops("fake", since_))
                              else None, timeout, 1.0) or []

        def state_of(call):
            return b.sql("SELECT state || ',' || level FROM held_calls WHERE call_id = %s" % b.q(call or "-"))

        # K13: level server: the question then how to answer, in private; « yes » decides it for her (done), 👎 on a
        # question refuses another; her space keeps the trace.
        since = last_seq("fake")
        h1 = eve_asks("space.describe", {"node": node13, "description": "first %s" % RUN})
        q1 = asked(since)
        time.sleep(3)
        q1 = [o for o in ops("fake", since) if o.get("op") == "direct" and o.get("user") == A["id"]]
        texts1 = [o.get("text", "") for o in q1]
        st_before = state_of(h1.get("call_id"))
        say("fake", None, A, "yes")
        done1 = b.wait_for(lambda: state_of(h1.get("call_id")).startswith("done") or None, 30, 1.0)
        told1 = wait_op("fake", since, lambda o: o.get("op") == "direct" and o.get("user") == A["id"]
                        and ("Done" in o.get("text", "") or "C'est fait" in o.get("text", "")), 30)
        desc1 = b.sql("SELECT coalesce(description, '') FROM nodes WHERE key = %s" % b.q(node13.split("~")[-1]))
        trace1 = find_event(alice, my_room, lambda e: e.get("sender") == b.STROMA
                            and ("Asked on" in (e.get("content") or {}).get("body", "")
                                 or "Demandé sur" in (e.get("content") or {}).get("body", "")), 30)
        since = last_seq("fake")
        h2 = eve_asks("space.describe", {"node": node13, "description": "second %s" % RUN})
        b.wait_for(lambda: next((o for o in ops("fake", since) if o.get("op") == "direct" and o.get("user") == A["id"]), None), 60, 1.0)
        qid2 = next((o.get("id") for o in ops("fake", since) if o.get("op") == "direct" and o.get("user") == A["id"]), None)
        inject("fake", {"type": "reaction", "place": None, "id": qid2 or "-", "author": A, "key": "👎"})
        rej2 = b.wait_for(lambda: state_of(h2.get("call_id")).startswith("rejected") or None, 30, 1.0)
        # its answer said before what follows (it would pass for the next question)
        wait_op("fake", since, lambda o: o.get("op") == "direct" and o.get("user") == A["id"]
                and ("Refused" in o.get("text", "") or "Refus" in o.get("text", "")), 30)
        check("K13", "a call of level server held for Alice: put to her in private (the request, then how to answer); "
              "« yes » decides it for her (done, told); 👎 on the question refuses another; her own space keeps the trace",
              h1.get("status") == "held" and st_before == "pending,server" and len(texts1) >= 2
              and any(("agreement" in t or "accord" in t) and "Ask %s" % RUN in t for t in texts1)
              and any("yes" in t or "oui" in t for t in texts1[1:]) and bool(done1) and bool(told1)
              and desc1 == "first %s" % RUN and bool(rej2) and bool(trace1),
              {"h1": h1, "before": st_before, "texts": texts1, "done": done1, "told": told1, "desc": desc1, "h2": h2,
               "qid2": qid2, "rej2": state_of(h2.get("call_id")), "trace": bool(trace1)})

        # K14: level device (a device-only action asked by the agent): the question with where to decide, her « yes »
        # refused with that sentence, nothing decided; from her session (the API, no device) refused too.
        since = last_seq("fake")
        h3 = eve_asks("space.set_visibility", {"node": node13, "visibility": "internal"})
        device_q = lambda o: (o.get("op") == "direct" and o.get("user") == A["id"]  # noqa: E731
                              and ("from your device" in o.get("text", "") or "depuis ton appareil" in o.get("text", "")))
        wait_op("fake", since, device_q, 60)
        time.sleep(3)
        q3 = [o.get("text", "") for o in ops("fake", since) if o.get("op") == "direct" and o.get("user") == A["id"]]
        since3 = last_seq("fake")
        say("fake", None, A, "yes")
        no3 = wait_op("fake", since3, lambda o: o.get("op") == "direct" and o.get("user") == A["id"]
                      and ("not enough" in o.get("text", "") or "ne suffit pas" in o.get("text", "")), 30)
        s3a, o3a = alice.call("approval.decide", {"call": h3.get("call_id") or "-", "decision": "approve"})
        check("K14", "a call of level device (a device-only action) held for Alice: the question says where to decide, no "
              "« reply yes or no »; her « yes » refused with that sentence, the call still pending; her session refused too",
              h3.get("status") == "held" and state_of(h3.get("call_id")) == "pending,device" and len(q3) == 1
              and bool(no3) and s3a >= 400,
              {"h3": h3, "q3": q3, "no3": no3, "api": [s3a, o3a], "state": state_of(h3.get("call_id"))})

        # K15: always allow here: Alice approves from her session (no device) with always; Eve's next call on that
        # space runs at once; listed in GET /approvals/always; taken back (approval.forget): held again.
        h4 = eve_asks("space.describe", {"node": node13, "description": "third %s" % RUN})
        s4, o4 = alice.call("approval.decide", {"call": h4.get("call_id") or "-", "decision": "approve", "always": True})
        h5 = eve_asks("space.describe", {"node": node13, "description": "fourth %s" % RUN})
        sl, lst = alice.api("GET", "/approvals/always?node=%s" % urllib.parse.quote(node13))
        mine15 = [a for a in (lst or {}).get("always", []) if a.get("action") == "space.describe"]
        sf, of_ = alice.call("approval.forget", {"id": (mine15[0] if mine15 else {}).get("id", "-")})
        h6 = eve_asks("space.describe", {"node": node13, "description": "fifth %s" % RUN})
        s4b, o4b = bob.call("approval.decide", {"call": h6.get("call_id") or "-", "decision": "approve"})
        check("K15", "always allow here: approved from Alice's session (no device) with always; Eve's next call on that "
              "space runs at once; listed for Alice; taken back, held again; Bob cannot decide it",
              h4.get("status") == "held" and s4 == 200 and ((o4 or {}).get("output") or {}).get("always") is not None
              and h5.get("status") == "done" and sl == 200 and len(mine15) == 1 and sf == 200
              and h6.get("status") == "held" and s4b >= 400,
              {"h4": h4, "decide": [s4, o4], "h5": h5, "list": [sl, lst], "forget": [sf, of_], "h6": h6, "bob": [s4b, o4b]})

        # K16: a message with three buttons (Eve's poll in the linked place): « Reply A, B or C »; Bob's « Beta »: his poll
        # response in the room; an answer outside the choices: an ordinary message.
        since = last_seq("fake")
        sp, op_ = eve.mx("PUT", "/rooms/%s/send/org.matrix.msc3381.poll.start/k16%s" % (g.enc(site_room), RUN), {
            "org.matrix.msc3381.poll.start": {"kind": "org.matrix.msc3381.poll.disclosed", "max_selections": 1,
                                              "question": {"org.matrix.msc1767.text": "Which one %s?" % RUN},
                                              "answers": [{"id": "a", "org.matrix.msc1767.text": "Alpha"},
                                                          {"id": "b", "org.matrix.msc1767.text": "Beta"},
                                                          {"id": "c", "org.matrix.msc1767.text": "Gamma"}]},
            "org.matrix.msc1767.text": "Which one %s?" % RUN})
        choose16 = wait_op("fake", since, lambda o: o.get("op") == "send" and o.get("place") == place
                           and ("“Alpha”, “Beta” or “Gamma”" in o.get("text", "")
                                or "« Alpha », « Beta » ou « Gamma »" in o.get("text", "")), 60)
        say("fake", place, B, "beta")
        resp16 = b.wait_for(lambda: next((e for e in messages(alice, site_room, 30) if e.get("type", "").endswith("poll.response")
                                          and e.get("sender") == bob.id), None), 40, 1.0)
        say("fake", place, B, "something else %s" % RUN)
        plain16 = find_event(alice, site_room, lambda e: (e.get("content") or {}).get("body") == "something else %s" % RUN, 30)
        check("K16", "a message with three buttons in a linked place: the question, then « Reply “Alpha”, “Beta” or "
              "“Gamma” »; Bob's « beta » is his poll response in the room; an answer outside the choices is copied as a message",
              sp == 200 and bool(choose16) and bool(resp16) and bool(plain16),
              {"poll": [sp, op_], "choose": choose16, "response": resp16, "plain": bool(plain16)})

        # K7: unlink, archive, unbind.
        since = last_seq("fake")
        s7, o7 = alice.call("channel.unlink", {"node": site})
        left = wait_op("fake", since, lambda o: o.get("op") == "leave" and o.get("place") == place)
        bye = next((o for o in ops("fake", since) if o.get("op") == "send" and o.get("place") == place), None)
        notice7 = find_event(alice, site_room, lambda e: e.get("sender") == b.STROMA and "no longer connected" in (e.get("content") or {}).get("body", ""))
        say("fake", place, A, "after the end %s" % RUN)
        time.sleep(6)
        copied = any("after the end %s" % RUN in (e.get("content") or {}).get("body", "") for e in messages(alice, site_room))
        old = g.create(alice, "Old %s" % RUN, "project", org)
        po = "po-" + RUN
        alice.call("channel.link", {"node": old, "channel": "fake", "place": po})
        since_o = last_seq("fake")
        sa, oa = alice.call("space.archive", {"node": old})
        archived = wait_op("fake", since_o, lambda o: o.get("op") == "leave" and o.get("place") == po, 60)
        said_arch = next((o for o in ops("fake", since_o) if o.get("op") == "send" and o.get("place") == po), None)
        su, ou = alice.call("identity.unbind", {"channel": "fake"})
        alice.call("identity.unbind", {"channel": "signal"})   # K17's device of the connector goes too
        gone = b.wait_for(lambda: connector_devices(alice) <= stale, 30, 2.0)
        check("K7", "channel.unlink and an archived node: announced on both sides, the connector leaves, nothing more is "
              "copied; identity.unbind: the device leaves Alice's list",
              s7 == 200 and bool(left) and bool(bye) and bool(notice7) and not copied and sa == 200 and bool(archived)
              and bool(said_arch) and su == 200 and gone and not identities(alice),
              {"unlink": [s7, o7], "left": left, "bye": bye, "copied": copied, "archive": [sa, oa], "archived": archived,
               "unbind": [su, ou], "devices": devices_of(alice), "stale": sorted(stale)})
        facts["k1_signed_by"] = facts.get("k1_signed")
        if facts.get("k1_signed") != alice.id:
            check("K1b", "Alice's message from outside is written by her (sender)", False, facts.get("k1_signed"))
    except Exception as e:  # noqa: BLE001 - reported as a failed check
        import traceback
        check("K!", "the series ran to its end", False, "%s: %s" % (e, traceback.format_exc()[-600:]))
    passed = sum(1 for r in results if r["ok"])
    print("RESUME CHANNELS %d/%d" % (passed, len(results)), flush=True)
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "channels-last.json"), "w") as f:
        json.dump({"run": RUN, "at": int(time.time()), "results": results, "facts": facts}, f, indent=1, default=str)
    return 0 if results and passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
