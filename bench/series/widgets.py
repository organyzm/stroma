#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""WIDGETS series of the Stroma test bench (stroma-08-widgets). Three parts, chained by bench/run.sh --series widgets
(which holds the bench lock):

  widgets.py prepare   (server, root)  the run's tree, the widgets @stroma put in the rooms, API checks; prints the
                                       checks, then one line "WIDGETS-PLAN <json>" for the browser part
  widgets-browser.mjs  (operations machine) the widgets in headless Chromium, as Bob, Carla, Dan and Alice
  widgets.py finish    (server, root)  reads the browser's lines on stdin; checks what the widgets did in Postgres;
                                       the confirmation from a device; the widget removed when the capability is
                                       disabled; RESUME for the whole series

Alice owns the run's tree (Widgets > Clients (folder) > Dupont (project)); Bob is a member, Carla a guest, Dan has no
role. Alice enables mail (examples/capabilities/send-email, whose manifest has a [widget]) on Clients.
  W1  the command center (stroma-16): Bob's, opened by Stroma's device when Alice gave him a role, carries the
      widgets (im.vector.modular.widgets, written by @stroma_device): the Tree, Actions (the generic form) and the
      E-mail widget (on mail.<domain>, stroma_api and capability, no space); the three pinned
  W2  the rooms of spaces keep the Tree only: no capability widget pinned in Dupont's room nor in the root's
  W3  Dan (no role) is not in Dupont's room: he cannot read its widgets (403), the API hides the space (404)
  W4  the widget is served on its own origin (mail.<domain>/widget/, CSP naming Stroma only), the capability's
      actions are not published; the API answers that origin's preflight (CORS) and not another one
  W5  sign-in: an OpenID token of another account (Carla's for Bob) is refused (openid_mismatch); a token said to
      come from another server is refused (that server does not know it)
  W6  the Actions widget is served by Stroma (/_stroma/v0/widgets/action/), Bob has his Impulse room too
  B1-B10 (browser) Bob: form active, sends (held for an owner); Carla: read-only, asks for access; Dan: nothing;
      a token of another account refused; Alice sets the mailbox in the widget; the Tree on the SDK; the widget of
      the command center lists the spaces; the Actions widget runs space.create from its generic form
  W7  Bob's mail.send from the widget is in held_calls (pending, by manage), through the write path, never sent yet
  W8  Carla's access.request is journaled (done, Alice asked); she still has no role
  W9  Alice's account.set from the widget: journaled with [secret], the secret nowhere in action_calls
  W10 a device-only action from a session (space.set_visibility, device: in the bench model) answers held: the
      person confirms it from her own verified device; (encrypted client) Alice approves: done
  W11 Alice disables mail on Clients: the API no longer offers it at Dupont; Dupont's room keeps the Tree only

Result in <STROMA_BENCH_HOME>/state/widgets-last.json; the last line is "RESUME WIDGETS: n/m ok".
"""
import json
import os
import secrets
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
import requests as rq  # noqa: E402

RUN = b.RUN_ID
results = rq.results
check = rq.check
WIDGET_TYPE = "im.vector.modular.widgets"
LAYOUT_TYPE = "io.element.widgets.layout"
MAIL_ORIGIN = "https://mail." + b.DOMAIN
# The bench's own Mailpit, by its alias (the send-email service is also on the shared traefik network).
MAILPIT_HOST = "%s-mailpit" % b.CONF["STROMA_BENCH_NAME"]
STATE_DIR = os.path.join(b.HOME, "state")
PLAN_FILE = os.path.join(STATE_DIR, "widgets-plan.json")
PREP_FILE = os.path.join(STATE_DIR, "widgets-prepare.json")


def raw(method, url, headers=None, body=None):
    req = urllib.request.Request(url, method=method, headers=headers or {}, data=body)
    try:
        with urllib.request.urlopen(req, timeout=20) as res:
            return res.status, dict(res.headers), res.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        return err.code, dict(err.headers), err.read().decode("utf-8", "replace")


def openid(person):
    s, token = person.mx("POST", "/user/%s/openid/request_token" % g.enc(person.id), {})
    return token if s == 200 else {}


def widget(person, room, key):
    st = person.state(room, WIDGET_TYPE, key)
    return st or {}


def prepare():
    alice, bob, carla, dan = g.Person("alice"), g.Person("bob"), g.Person("carla"), g.Person("dan")
    plan = {}
    try:
        root_name = "Widgets %s" % RUN
        root = g.create(alice, root_name, "organization")
        clients_name = "Clients %s" % RUN
        clients = g.create(alice, clients_name, "folder", root)
        dupont = g.create(alice, "Dupont %s" % RUN, "project", clients)
        for who, role in ((bob, "member"), (carla, "guest")):
            s, out = alice.call("role.grant", {"node": root, "user": who.id, "role": role})
            if s != 200:
                raise RuntimeError("grant: %s %s" % (s, out))
        sender = "studio-%s@%s" % (RUN, b.DOMAIN)
        secret = "w1dget-%s-%s" % (RUN, secrets.token_hex(6))
        s, out = alice.call("capability.enable", {"node": clients, "capability": "mail", "settings": {"from": sender},
                                                  "account": {"smtp_url": "smtp://bench:%s@%s:1025" % (secret, MAILPIT_HOST)}})
        if s != 200:
            raise RuntimeError("enable: %s %s" % (s, out))
        key = dupont.split("~")[-1]
        droom = g.room_of(alice, dupont)
        rroom = g.room_of(alice, root)
        for p in (alice, bob, carla):
            g.accept(p, droom)
        g.accept(alice, rroom)

        # W1: Bob's command center, opened when he received his role, carries the widgets.
        center = b.wait_for(lambda: b.sql("SELECT room_id FROM request_rooms WHERE user_id = %s AND purpose = 'command' "
                                          "ORDER BY created_at DESC LIMIT 1" % b.q(bob.id)), 60, 1)
        if center:
            g.accept(bob, center)
        w = (b.wait_for(lambda: widget(bob, center, "stroma-cap-mail").get("url"), 60, 1) and
             widget(bob, center, "stroma-cap-mail")) if center else {}
        w = w or {}
        actions_w = widget(bob, center, "stroma-actions") if center else {}
        tree_c = widget(bob, center, "stroma-tree") if center else {}
        layout_c = (bob.state(center, LAYOUT_TYPE) or {}) if center else {}
        s_c, body_c = bob.mx("GET", "/rooms/%s/state" % g.enc(center)) if center else (0, [])
        events_c = body_c.get("value", body_c) if isinstance(body_c, dict) else (body_c or [])
        writers = {e.get("sender") for e in events_c if isinstance(e, dict) and e.get("type") == WIDGET_TYPE}
        center_url = w.get("url", "")
        check("W1", "Bob's command center, opened by Stroma's device when Alice gave him his role, carries the widgets "
              "(written by @stroma_device): the Tree, Actions (the generic form), the E-mail widget without a space; "
              "the three pinned",
              center and center_url.startswith(MAIL_ORIGIN + "/widget/index.html?stroma_api=")
              and "capability=mail" in center_url and "node=" not in center_url
              and "/widgets/action/index.html" in actions_w.get("url", "") and tree_c.get("url")
              and set(layout_c.get("widgets", {})) == {"stroma-tree", "stroma-actions", "stroma-cap-mail"}
              and writers == {rq.DEVICE},
              {"center": center, "widget": w, "actions": actions_w, "layout": layout_c, "writers": writers})
        # The E-mail widget of Dupont, as the browser part opens it: the command center's URL with Dupont's key.
        url = center_url + ("&node=%s" % key if center_url else "")

        # W2: the rooms of spaces keep the Tree only.
        layout = alice.state(droom, LAYOUT_TYPE) or {}
        check("W2", "the rooms of spaces keep the Tree only (stroma-16): no E-mail widget pinned in Dupont's room (where "
              "mail is enabled) nor in the root's",
              not widget(alice, droom, "stroma-cap-mail").get("url") and not widget(alice, rroom, "stroma-cap-mail").get("url")
              and widget(alice, droom, "stroma-tree").get("url") and widget(alice, rroom, "stroma-tree").get("url")
              and set(layout.get("widgets", {})) == {"stroma-tree"},
              {"dupont": widget(alice, droom, "stroma-cap-mail"), "layout": layout})

        # W3: Dan.
        s_state, _ = dan.mx("GET", "/rooms/%s/state/%s/stroma-cap-mail" % (g.enc(droom), WIDGET_TYPE))
        s_node, _ = dan.api("GET", "/nodes/" + dupont)
        s_caps, _ = dan.api("GET", "/capabilities/at/" + dupont)
        check("W3", "Dan (no role) is not in Dupont's room: its widgets are not his to read (403); the API hides the space "
              "(404)", s_state == 403 and s_node == 404 and s_caps == 404, (s_state, s_node, s_caps))

        # W4: the widget's origin, CORS.
        s_page, h_page, page = raw("GET", url.split("?")[0])
        s_act, _, _ = raw("POST", MAIL_ORIGIN + "/actions/mail.send", {"Content-Type": "application/json"}, b"{}")
        api_public = g.PUBLIC + "/_stroma/v0/actions/mail.send"
        pre = {"Access-Control-Request-Method": "POST", "Access-Control-Request-Headers": "authorization,content-type"}
        s_ok, h_ok, _ = raw("OPTIONS", api_public, {**pre, "Origin": MAIL_ORIGIN})
        s_bad, h_bad, _ = raw("OPTIONS", api_public, {**pre, "Origin": "https://evil.example"})
        low = lambda h: {k.lower(): v for k, v in h.items()}  # noqa: E731
        check("W4", "the widget is served on its own origin (mail.<domain>/widget/, CSP naming Stroma only), the "
              "capability's actions are not published; the API answers that origin's preflight, not another's",
              s_page == 200 and ('content="%s/_stroma/v0"' % g.PUBLIC) in page
              and g.PUBLIC in low(h_page).get("content-security-policy", "") and s_act == 404
              and low(h_ok).get("access-control-allow-origin") == MAIL_ORIGIN
              and "access-control-allow-origin" not in low(h_bad),
              {"page": s_page, "actions": s_act, "ok": low(h_ok), "bad": low(h_bad)})

        # W5: sign-in refusals.
        tok_c = openid(carla)
        s1, o1 = b.http("POST", g.API + "/login/openid", {**tok_c, "user_id": bob.id})
        tok_b = openid(bob)
        s2, o2 = b.http("POST", g.API + "/login/openid", {**tok_b, "matrix_server_name": "other.invalid"})
        check("W5", "an OpenID token of another account (Carla's, for Bob) is refused (openid_mismatch); a token said to "
              "come from another server is refused", s1 == 401 and o1.get("code") == "openid_mismatch"
              and s2 == 401 and o2.get("code") == "openid", (s1, o1, s2, o2))

        # W6: the Actions widget is Stroma's; Bob's Impulse room.
        actions_url = actions_w.get("url", "")
        s_aw, _, page_aw = raw("GET", actions_url.split("?")[0]) if actions_url else (0, {}, "")
        impulse = b.wait_for(lambda: b.sql("SELECT room_id FROM request_rooms WHERE user_id = %s AND purpose = 'impulse' "
                                           "LIMIT 1" % b.q(bob.id)), 60, 1)
        check("W6", "the Actions widget is served by Stroma (/_stroma/v0/widgets/action/), Bob has his Impulse room too",
              s_aw == 200 and "./app.js" in page_aw and bool(impulse), {"actions": (s_aw, actions_url), "impulse": impulse})

        tree = widget(alice, droom, "stroma-tree").get("url", "")
        plan = {
            "run": RUN, "domain": b.DOMAIN, "room": droom, "dm_room": center, "mail_url": url, "tree_url": tree,
            "dm_url": center_url or url, "actions_url": actions_url, "root": root, "root_name": root_name, "clients": clients,
            "clients_name": clients_name, "dupont": dupont,
            "users": {p.user: p.id for p in (alice, bob, carla, dan)},
            "openid": {p.user: openid(p) for p in (alice, bob, carla, dan)},
            "to": "client-%s@bakery.example" % RUN, "subject": "Quote %s" % RUN,
            "smtp_secret": "w1dget-dupont-%s" % secrets.token_hex(6),
        }
        plan["smtp"] = "smtp://bench:%s@%s:1025" % (plan["smtp_secret"], MAILPIT_HOST)
        plan["secrets"] = [secret, plan["smtp_secret"]]
    except Exception as e:  # noqa: BLE001
        check("W0", "the WIDGETS set-up ran", False, repr(e))
    finally:
        for p in (alice, bob, carla, dan):
            p.logout()
    os.makedirs(STATE_DIR, mode=0o700, exist_ok=True)
    with open(PREP_FILE, "w") as f:
        json.dump({"run": RUN, "results": results}, f)
    fd = os.open(PLAN_FILE, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(plan, f)
    browser = {k: v for k, v in plan.items() if k not in ("secrets",)}
    print("WIDGETS-PLAN " + json.dumps(browser), flush=True)


def finish():
    try:
        with open(PREP_FILE) as f:
            results.extend(json.load(f)["results"])
        with open(PLAN_FILE) as f:
            plan = json.load(f)
    except (OSError, ValueError) as e:
        plan = {}
        check("W0", "the plan of the prepare part is there", False, repr(e))
    facts = {}
    for line in sys.stdin:
        try:
            o = json.loads(line)
        except ValueError:
            continue
        if "facts" in o:
            facts = o["facts"]
        elif "code" in o:
            check(o["code"], o["label"], o["ok"], o.get("detail", ""))
    if not any(r["code"].startswith("B") for r in results):
        check("B98", "the browser part printed its checks", False, "no B line on stdin")
    alice = g.Person("alice")
    carla = g.Person("carla")
    try:
        if plan:
            finish_checks(plan, facts, alice, carla)
    except Exception as e:  # noqa: BLE001
        check("W99", "the WIDGETS finish ran to the end", False, repr(e))
    finally:
        if plan.get("root"):
            alice.call("space.archive", {"node": plan["root"]})
        for p in (alice, carla):
            p.logout()
        try:
            os.remove(PLAN_FILE)
        except OSError:
            pass
    ok = sum(1 for x in results if x["ok"])
    with open(os.path.join(STATE_DIR, "widgets-last.json"), "w") as f:
        json.dump({"run": plan.get("run", RUN), "results": results}, f, indent=1)
    print("RESUME WIDGETS: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


def finish_checks(plan, facts, alice, carla):
    dupont, clients, droom = plan["dupont"], plan["clients"], plan["room"]
    key = dupont.split("~")[-1]
    # W7: Bob's send, held.
    call = facts.get("bob_call") or "-"
    row = b.sql("SELECT json_build_object('action', action, 'state', state, 'by', approver::text, 'actor', actor::text)::text "
                "FROM held_calls WHERE call_id = %s" % b.q(call))
    held = json.loads(row) if row else {}
    sent = b.sql("SELECT status FROM action_calls WHERE call_id = %s" % b.q(call))
    check("W7", "Bob's mail.send from the widget went through the write path: held (pending, waiting for manage), "
          "journaled held, nothing sent yet", held.get("action") == "mail.send" and held.get("state") == "pending"
          and "manage" in (held.get("by") or "") and plan["users"]["bob"] in (held.get("actor") or "")
          and sent == "held", {"held": held, "journal": sent})

    # W8: Carla's access request.
    row = b.sql("SELECT json_build_object('status', status, 'output', output)::text FROM action_calls "
                "WHERE action = 'access.request' AND actor LIKE %s AND input->>'node' IN (%s, %s) "
                "ORDER BY created_at DESC LIMIT 1" % (b.q("%" + plan["users"]["carla"] + "%"), b.q(dupont), b.q(key)))
    req = json.loads(row) if row else {}
    s, can = carla.api("GET", "/can?permission=contribute&node=" + key)
    check("W8", "Carla's access.request is journaled (done, Alice asked in her command room); Carla still cannot "
          "contribute", req.get("status") == "done" and plan["users"]["alice"] in (req.get("output") or {}).get("asked", [])
          and s == 200 and can.get("allowed") is False, {"req": req, "can": can})

    # W9: the mailbox set from the widget.
    row = b.sql("SELECT input::text FROM action_calls WHERE action = 'account.set' AND input->>'node' IN (%s, %s) "
                "ORDER BY created_at DESC LIMIT 1" % (b.q(dupont), b.q(key)))
    leaked = b.sql("SELECT count(*) FROM action_calls WHERE input::text LIKE %s OR coalesce(output::text, '') LIKE %s"
                   % (b.q("%" + plan["smtp_secret"] + "%"), b.q("%" + plan["smtp_secret"] + "%")))
    check("W9", "Alice's account.set from the widget is journaled with [secret], the secret nowhere in action_calls",
          row and "[secret]" in row and leaked == "0", {"input": row, "leaked": leaked})

    # W10: a device-only action from a session waits for the person's own device.
    # The encrypted client signs in to the API as a widget does and makes the call once its device is listening.
    _, aroom, _ = rq.secure_room(alice)
    if aroom:
        g.accept(alice, aroom)
    rq.node_client()
    confirmed = rq.run_client({"mode": "widgets", "ns": g.NS, "rooms": {"alice": aroom}, "root": plan["root"],
                               "api": g.PUBLIC + "/_stroma/v0", "node": dupont}, users=("alice",))
    vcall = confirmed.get("call") or "-"
    held = confirmed.get("held") or {}
    row = b.sql("SELECT approver::text FROM held_calls WHERE call_id = %s" % b.q(vcall))
    state = b.sql("SELECT state FROM held_calls WHERE call_id = %s" % b.q(vcall))
    check("W10", "space.set_visibility (device-only in the bench model) asked through the API, as a widget would: held "
          "until Alice confirms from her own verified device (by: herself); she approves in her encrypted room: done",
          confirmed.get("held_http") == 202 and "own device" in held.get("reason", "")
          and plan["users"]["alice"] in (row or "") and state == "done" and confirmed.get("confirm_status") == "done",
          {"client": confirmed, "by": row, "state": state})

    # W11: disabled: the API no longer offers it there; the room of the space keeps the Tree only.
    s, out = alice.call("capability.disable", {"node": clients, "capability": "mail"})
    s_at, at = alice.api("GET", "/capabilities/at/" + dupont)
    names = [c.get("capability") for c in (at.get("capabilities", []) if isinstance(at, dict) else []) if c.get("enabled")]
    layout = alice.state(droom, LAYOUT_TYPE) or {}
    check("W11", "Alice disables mail on Clients: the API no longer offers it at Dupont; Dupont's room keeps the Tree "
          "only", s == 200 and s_at == 200 and "mail" not in names and set(layout.get("widgets", {})) == {"stroma-tree"}
          and widget(alice, droom, "stroma-tree").get("url"),
          {"disable": (s, out), "at": (s_at, at), "layout": layout})


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "prepare":
        prepare()
    elif len(sys.argv) > 1 and sys.argv[1] == "finish":
        finish()
    else:
        sys.exit("usage: widgets.py prepare|finish")
