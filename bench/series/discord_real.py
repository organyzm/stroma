#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""DISCORD-REAL series of the Stroma test bench (stroma-20-canaux): the Discord adapter against the real Discord, with
a test bot in a test server. Runs on the server, as root, through bench/run.sh --deploy --series discord (which sends
the operator's file and holds the bench lock). Disabled (exit 0, nothing done) without <STROMA_BENCH_HOME>/discord.env:
APP_ID, BOT_TOKEN, GUILD_ID (CLIENT_SECRET optional), sent by bench/run.sh from STROMA_BENCH_DISCORD_ENV (default
~/.config/stroma-test/discord.env, absent on most machines); never committed, never printed.

The server may be shared with other uses: the account of the bench ([[channels.accounts]] "discord", written by
scripts/install.sh from that file) is confined to the category "stroma-test" ("category": it makes, moves and archives
places only there and hears nothing outside it), declares its slash commands in that server only ("slash_commands =
guilds"), and this series touches only what it made: its channels, its webhooks, the category, its server's commands
(removed at the end).

Alice owns the run's organisation, Bob is a member, Eve plays the agent every node calls.
  R1  the bot's gateway is ready (the intents Message Content and Server Members accepted; Discord closes the gateway
      otherwise), the application allows both intents; slash commands in the server only, none global
  R2  the server attached to the organisation: without a client secret, by the operator's configuration ("hosts":
      channel.attach_host without an installation's proof, a bench path); Bob (no right to manage) refused
  R3  channel.create_place: a private channel in the category stroma-test, its overwrites read back from Discord
      (everyone denied the view, the bot allowed, no one else: nobody of the space is linked), announced there and in
      the room
  R4  Alice's Matrix message posted by a webhook under her name, once; a message of the bot itself is not copied back
  R5  an entry from Discord: a plain webhook's message is ignored (no loop); the test webhook person ("test_person_prefix")
      is not linked: a guest of Stroma's namespace with the role guest; calling the agent is neutralized
  R6  the agent's answer (Eve) and its edits: one Discord message under her name, edited in place
  R7  channel.unlink: announced on both sides, the connector's webhook gone, nothing more copied; an archived space:
      its channel announced, read-only (everyone denied sending, still hidden), kept in the category; then the
      series deletes its channels, the category when empty, the server's commands, the host

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/discord-real-last.json (no secret in it).
"""
import json
import os
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402

RUN = b.RUN_ID
API = "https://discord.com/api/v10"
CATEGORY = "stroma-test"
PREFIX = "[stroma-test] "
VIEW, SEND, HISTORY, MANAGE_WEBHOOKS = 1024, 2048, 65536, 536870912
ENV_FILE = os.path.join(b.HOME, "discord.env")
results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": detail if not ok else ""})
    print("%s %-3s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:500]) if detail and not ok else ""),
          flush=True)
    return ok


def read_env(path):
    out = {}
    for line in open(path, encoding="utf-8"):
        line = line.strip()
        if "=" in line and not line.startswith("#"):
            k, v = line.split("=", 1)
            out[k.strip()] = v.strip().strip("'\"")
    return out


ENV = read_env(ENV_FILE) if os.path.exists(ENV_FILE) else {}
TOKEN, APP, GUILD = ENV.get("BOT_TOKEN", ""), ENV.get("APP_ID", ""), ENV.get("GUILD_ID", "")


def dc(method, path, body=None, auth=True):
    """Discord's REST API as the bot; waits as long as Discord asks on 429 (Retry-After)."""
    for _ in range(6):
        data = None if body is None else json.dumps(body).encode()
        headers = {"Content-Type": "application/json", "User-Agent": "DiscordBot (stroma-bench, 0.1)"}
        if auth:
            headers["Authorization"] = "Bot " + TOKEN
        req = urllib.request.Request(API + path, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                raw = r.read()
                return r.status, json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                v = json.loads(raw) if raw else {}
            except ValueError:
                v = {"text": raw[:200].decode("utf-8", "replace")}
            if e.code == 429:
                wait = float(v.get("retry_after") or e.headers.get("Retry-After") or 1.0)
                time.sleep(min(max(wait, 0.2), 30.0))
                continue
            return e.code, v
    return 429, {"message": "rate limited"}


def channel_messages(place, n=50):
    s, v = dc("GET", "/channels/%s/messages?limit=%d" % (place, n))
    return v if s == 200 and isinstance(v, list) else []


def wait_message(place, pred, timeout=60):
    return b.wait_for(lambda: next((m for m in channel_messages(place) if pred(m)), None), timeout, 2.0)


def messages(person, room, n=50):
    s, body = person.mx("GET", "/rooms/%s/messages?dir=b&limit=%d" % (g.enc(room), n))
    return body.get("chunk", []) if s == 200 else []


def find_event(person, room, pred, timeout=60):
    return b.wait_for(lambda: next((e for e in messages(person, room) if pred(e)), None), timeout, 1.5)


def body_of(e):
    return (e.get("content") or {}).get("body", "")


def category_id():
    s, all_ = dc("GET", "/guilds/%s/channels" % GUILD)
    if s != 200:
        return None, []
    cat = next((c["id"] for c in all_ if c.get("type") == 4 and c.get("name", "").lower() == CATEGORY), None)
    return cat, [c for c in all_ if cat and c.get("parent_id") == cat]


def overwrite(chan, oid):
    return next((o for o in (chan or {}).get("permission_overwrites", []) if o.get("id") == oid), None)


def bits(o, k):
    return int((o or {}).get(k) or 0)


def main():
    if not (TOKEN and APP and GUILD):
        print("DISCORD-REAL skipped: no %s (bench/run.sh --deploy --series discord sends STROMA_BENCH_DISCORD_ENV)" % ENV_FILE)
        print("RESUME DISCORD-REAL 0/0", flush=True)
        return 0
    alice, bob, eve = g.Person("alice"), g.Person("bob"), g.Person("eve")
    made, facts = [], {}
    org = None
    try:
        # What an earlier run left in the category (only this series makes channels there): removed first.
        cat, children = category_id()
        for c in children:
            dc("DELETE", "/channels/%s" % c["id"])
        facts["leftovers"] = len(children)

        # R1: the gateway, the intents, the commands.
        s_me, me = dc("GET", "/users/@me")
        bot_id = (me or {}).get("id")
        s_app, app = dc("GET", "/applications/@me")
        flags = int((app or {}).get("flags") or 0)
        content_ok = bool(flags & ((1 << 18) | (1 << 19)))
        members_ok = bool(flags & ((1 << 14) | (1 << 15)))
        ready = b.wait_for(lambda: b.log_lines(lambda f: f.get("message") == "Discord gateway ready", "30m"), 90, 3.0)
        last = ready[-1] if ready else {}
        s_gc, gcmds = dc("GET", "/applications/%s/guilds/%s/commands" % (APP, GUILD))
        s_glob, glob = dc("GET", "/applications/%s/commands" % APP)
        names = sorted(c.get("name") for c in (gcmds or []) if isinstance(c, dict))
        check("R1", "the bot's gateway is ready (intents Message Content and Server Members accepted, confined to its "
              "category); slash commands declared in the test server only, none global",
              s_me == 200 and (me or {}).get("bot") is True and content_ok and members_ok and bool(ready)
              and last.get("confined") in (True, "true") and s_gc == 200 and "connect" in names and s_glob == 200 and glob == [],
              {"me": s_me, "flags": flags, "ready": last, "guild_commands": [s_gc, names], "global": [s_glob, glob]})

        # R2: the server attached to the organisation (the operator's configuration: no client secret needed).
        org = g.create(alice, "Discord %s" % RUN, "organization")
        alice.call("role.grant", {"node": org, "user": bob.id, "role": "member"})
        sb, ob = bob.call("channel.attach_host", {"node": org, "channel": "discord", "host": GUILD})
        sa, oa = alice.call("channel.attach_host", {"node": org, "channel": "discord", "host": GUILD})
        attached = b.sql("SELECT node_key FROM channel_hosts WHERE channel = 'discord' AND host = %s" % b.q(GUILD))
        install = None
        if ENV.get("CLIENT_SECRET"):
            si, oi = alice.api("POST", "/channels/discord/install", {"node": org})
            install = [si, (oi or {}).get("url", "")[:60]]
        facts["install"] = install
        check("R2", "the test server attached to the organisation by the operator's configuration (hosts: a bench path, "
              "no installation); Bob, who may not manage it, refused",
              sb >= 400 and sa == 200 and ((oa or {}).get("output") or {}).get("by") == "operator" and attached == org.split("~")[-1],
              {"bob": [sb, ob], "alice": [sa, oa], "attached": attached, "install": install})

        # R3: a private channel made for a space.
        node = g.create(alice, "Relie %s" % RUN, "project", org)
        room = g.room_of(alice, node)
        g.accept(alice, room)
        s3, o3 = alice.call("channel.create_place", {"node": node, "channel": "discord", "name": "stroma-test-relie"})
        out3 = (o3 or {}).get("output") or {}
        place = out3.get("place")
        if place:
            made.append(place)
        cat, _ = category_id()
        s_ch, chan = dc("GET", "/channels/%s" % place) if place else (0, {})
        chan = chan or {}
        ev, bo = overwrite(chan, GUILD), overwrite(chan, bot_id)
        others = [o for o in chan.get("permission_overwrites", []) if o.get("id") not in (GUILD, bot_id)]
        hello = wait_message(place, lambda m: (m.get("author") or {}).get("id") == bot_id and not m.get("webhook_id")) if place else None
        notice = find_event(alice, room, lambda e: e.get("sender") == b.STROMA and "connected to" in body_of(e))
        want = VIEW | SEND | MANAGE_WEBHOOKS
        check("R3", "channel.create_place: a private channel in the category stroma-test; read back from Discord: everyone "
              "denied the view, the bot allowed to view, send and manage webhooks, nobody else; announced there and in "
              "the room",
              s3 == 200 and out3.get("private") is True and s_ch == 200 and bool(cat) and chan.get("parent_id") == cat
              and bool(bits(ev, "deny") & VIEW) and (bits(bo, "allow") & want) == want
              and others == [] and bool(hello) and bool(notice),
              {"made": [s3, o3], "channel": [s_ch, chan.get("parent_id"), cat, chan.get("permission_overwrites")],
               "hello": bool(hello), "notice": bool(notice)})
        facts["place_name"] = chan.get("name")

        # R4: Alice in Matrix -> a webhook under her name; the bot's own message is not copied back.
        text4 = "hello from Matrix %s" % RUN
        alice.mx("PUT", "/rooms/%s/send/m.room.message/r4%s" % (g.enc(room), RUN), {"msgtype": "m.text", "body": text4})
        posted = wait_message(place, lambda m: m.get("webhook_id") and text4 in m.get("content", ""))
        own = "the bot itself %s" % RUN
        dc("POST", "/channels/%s/messages" % place, {"content": own, "allowed_mentions": {"parse": []}})
        time.sleep(8)
        chunk = messages(alice, room)
        copies = [e for e in chunk if body_of(e) == text4]
        back = [e for e in chunk if own in body_of(e)]
        check("R4", "Alice's Matrix message posted by the connector's webhook under her name, once in the room; a message "
              "of the bot itself is not copied back",
              bool(posted) and (posted.get("author") or {}).get("username", "").startswith("Alice") and len(copies) == 1 and not back,
              {"posted": posted and {k: posted.get(k) for k in ("content", "webhook_id")}, "author": posted and posted.get("author"),
               "copies": len(copies), "back": len(back)})

        # R5: an entry from Discord (a test webhook stands for a person without a second account).
        s_h, hook = dc("POST", "/channels/%s/webhooks" % place, {"name": "stroma-test-person"})
        hook = hook or {}

        def as_person(name, content):
            return dc("POST", "/webhooks/%s/%s?wait=true" % (hook.get("id"), hook.get("token")),
                      {"content": content, "username": name, "allowed_mentions": {"parse": []}}, auth=False)
        plain = "a plain webhook %s" % RUN
        as_person("Nobody", plain)
        guest_text = "hi from a guest %s" % RUN
        as_person(PREFIX + "Gina", guest_text)
        gev = find_event(alice, room, lambda e: body_of(e) == guest_text)
        gid = (gev or {}).get("sender", "")
        role = b.sql("SELECT role FROM role_grants WHERE node = %s AND subject = %s" % (b.q(node.split("~")[-1]), b.q(gid))) if gid else ""
        as_person(PREFIX + "Gina", "@agent what is this %s" % RUN)
        call5 = find_event(alice, room, lambda e: "what is this %s" % RUN in body_of(e))
        c5 = (call5 or {}).get("content") or {}
        plain_in = any(plain in body_of(e) for e in messages(alice, room))
        check("R5", "an entry from Discord: a plain webhook ignored; the test person (not linked) a guest of Stroma's "
              "namespace with the role guest; her call of the agent neutralized",
              s_h == 200 and not plain_in and gid.startswith("@stroma_ch_discord_") and role == "guest"
              and (c5.get("m.mentions") or {}).get("user_ids") in ([], None) and "@agent" not in c5.get("body", "x@agent"),
              {"hook": s_h, "plain_in": plain_in, "guest": gid, "role": role, "call": c5})

        # R6: Eve's answer and its edits, one Discord message edited in place.
        alice.call("role.grant", {"node": node, "user": eve.id, "role": "member"})
        g.accept(eve, room)
        s, r = eve.mx("PUT", "/rooms/%s/send/m.room.message/r6%s" % (g.enc(room), RUN), {"msgtype": "m.text", "body": "Working %s" % RUN})
        first = r.get("event_id")
        for i, e in enumerate(("Step %s" % RUN, "Done %s" % RUN)):
            time.sleep(1.5)
            eve.mx("PUT", "/rooms/%s/send/m.room.message/r6e%d%s" % (g.enc(room), i, RUN),
                   {"msgtype": "m.text", "body": "* " + e, "m.new_content": {"msgtype": "m.text", "body": e},
                    "m.relates_to": {"rel_type": "m.replace", "event_id": first}})
        done = wait_message(place, lambda m: m.get("webhook_id") and m.get("content") == "Done %s" % RUN, 60)
        time.sleep(3)
        mine = [m for m in channel_messages(place) if RUN in m.get("content", "")
                and any(w in m.get("content", "") for w in ("Working", "Step", "Done"))]
        check("R6", "the agent's answer (Eve) and its edits: one Discord message under her name, edited in place",
              bool(done) and (done.get("author") or {}).get("username", "").startswith("Eve") and len(mine) == 1
              and bool(done.get("edited_timestamp")),
              {"done": done and {k: done.get(k) for k in ("content", "edited_timestamp")}, "author": done and done.get("author"),
               "messages": [m.get("content") for m in mine]})

        # R7: unlink, then an archived space.
        before = {m.get("id") for m in channel_messages(place)}
        s7, o7 = alice.call("channel.unlink", {"node": node})
        bye = wait_message(place, lambda m: (m.get("author") or {}).get("id") == bot_id and not m.get("webhook_id")
                           and m.get("id") not in before)
        notice7 = find_event(alice, room, lambda e: e.get("sender") == b.STROMA and "no longer connected" in body_of(e))
        after = "after the end %s" % RUN
        as_person(PREFIX + "Gina", after)
        time.sleep(8)
        copied = any(after in body_of(e) for e in messages(alice, room))
        s_w, whs = dc("GET", "/channels/%s/webhooks" % place)
        stroma_hook = [w.get("id") for w in (whs or []) if w.get("name") == "Stroma"]
        old = g.create(alice, "Archive %s" % RUN, "project", org)
        sa2, oa2 = alice.call("channel.create_place", {"node": old, "channel": "discord", "name": "stroma-test-archive"})
        place2 = ((oa2 or {}).get("output") or {}).get("place")
        if place2:
            made.append(place2)
            wait_message(place2, lambda m: (m.get("author") or {}).get("id") == bot_id)
        sarch, oarch = alice.call("space.archive", {"node": old})
        ro = b.wait_for(lambda: (lambda c: c if bits(overwrite(c, GUILD), "deny") & SEND else None)(dc("GET", "/channels/%s" % place2)[1] or {}),
                        60, 3.0) if place2 else None
        said = len([m for m in channel_messages(place2) if (m.get("author") or {}).get("id") == bot_id]) >= 2 if place2 else False
        check("R7", "channel.unlink: announced in the channel and the room, the connector's webhook gone, nothing more "
              "copied; an archived space: announced, its channel read-only (everyone denied sending, still hidden), kept in "
              "the category stroma-test",
              s7 == 200 and bool(bye) and bool(notice7) and not copied and s_w == 200 and not stroma_hook
              and sa2 == 200 and sarch == 200 and bool(ro) and bool(bits(overwrite(ro, GUILD), "deny") & VIEW)
              and (ro or {}).get("parent_id") == cat and said,
              {"unlink": [s7, o7], "bye": bool(bye), "notice": bool(notice7), "copied": copied, "hooks": [s_w, stroma_hook],
               "archive": [sa2, sarch, oarch], "overwrites": (ro or {}).get("permission_overwrites"), "said": said})
    except Exception as e:  # noqa: BLE001 - reported as a failed check
        import traceback
        check("R!", "the series ran to its end", False, "%s: %s" % (e, traceback.format_exc()[-600:]))
    finally:
        # Only what this series made: its channels (their webhooks go with them), the category when empty, the
        # server's commands, the host.
        gone = []
        for c in made:
            gone.append(dc("DELETE", "/channels/%s" % c)[0])
        cat, children = category_id()
        if cat and not children:
            gone.append(dc("DELETE", "/channels/%s" % cat)[0])
        cmds = dc("PUT", "/applications/%s/guilds/%s/commands" % (APP, GUILD), [])[0]
        if org:
            alice.call("channel.detach_host", {"node": org, "channel": "discord", "host": GUILD})
        facts["cleanup"] = gone + [cmds]
        print("cleanup: %d channel(s) deleted, category %s, server commands removed (%s)"
              % (len(made), "deleted" if cat and not children else "kept (not empty)" if cat else "absent", cmds), flush=True)
    passed = sum(1 for r in results if r["ok"])
    print("RESUME DISCORD-REAL %d/%d" % (passed, len(results)), flush=True)
    os.makedirs(os.path.join(b.HOME, "state"), exist_ok=True)
    with open(os.path.join(b.HOME, "state", "discord-real-last.json"), "w") as f:
        json.dump({"run": RUN, "at": int(time.time()), "results": results, "facts": facts}, f, indent=1, default=str)
    return 0 if results and passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
