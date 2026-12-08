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
  W1  injection: Dupont's room (below Clients) has the E-mail widget (im.vector.modular.widgets, state key
      stroma-cap-mail, by @stroma), its URL on mail.<domain> with stroma_api, capability and node; pinned next to
      the Tree in the layout
  W2  the root's room (above Clients, where mail is not enabled) has no E-mail widget; the Tree is still there
  W3  Dan (no role) is not in Dupont's room: he cannot read its widgets (403), the API hides the space (404)
  W4  the widget is served on its own origin (mail.<domain>/widget/, CSP naming Stroma only), the capability's
      actions are not published; the API answers that origin's preflight (CORS) and not another one
  W5  sign-in: an OpenID token of another account (Carla's for Bob) is refused (openid_mismatch); a token said to
      come from another server is refused (that server does not know it)
  W6  Bob's command room (direct message) has the E-mail widget too, without a space (D24)
  B1-B9 (browser) Bob: form active, sends (held for an owner); Carla: read-only, asks for access; Dan: nothing;
      a token of another account refused; Alice sets the mailbox in the widget; the Tree on the SDK; the widget of
      the command room lists the spaces
  W7  Bob's mail.send from the widget is in held_calls (pending, by manage), through the write path, never sent yet
  W8  Carla's access.request is journaled (done, Alice asked); she still has no role
  W9  Alice's account.set from the widget: journaled with [secret], the secret nowhere in action_calls
  W10 a device-only action from a session (space.set_visibility, device: in the bench model) answers held: the
      person confirms it from her own verified device; (encrypted client) Alice approves: done
  W11 Alice disables mail on Clients: the E-mail widget leaves Dupont's room (empty content) and the layout; the
      Tree stays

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

        # W1: the widget in Dupont's room.
        w = b.wait_for(lambda: widget(alice, droom, "stroma-cap-mail").get("url"), 60, 1) and \
            widget(alice, droom, "stroma-cap-mail")
        w = w or {}
        layout = alice.state(droom, LAYOUT_TYPE) or {}
        url = w.get("url", "")
        check("W1", "Dupont's room (below Clients, where mail is enabled) has the E-mail widget, put by @stroma: its page "
              "on mail.<domain>, with stroma_api, capability and node; pinned next to the Tree",
              url.startswith(MAIL_ORIGIN + "/widget/index.html?stroma_api=") and "capability=mail" in url
              and ("node=%s" % key) in url and "$matrix_user_id" in url and w.get("type") == "m.custom"
              and widget(alice, droom, "stroma-tree").get("url")
              and set(layout.get("widgets", {})) == {"stroma-tree", "stroma-cap-mail"}, {"widget": w, "layout": layout})

        # W2: none above.
        check("W2", "the root's room (above Clients) has no E-mail widget; its Tree widget is there",
              not widget(alice, rroom, "stroma-cap-mail").get("url") and widget(alice, rroom, "stroma-tree").get("url"),
              widget(alice, rroom, "stroma-cap-mail"))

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

        # W6: the command room of Bob.
        dm = g.command_room(bob)
        dmw = b.wait_for(lambda: widget(bob, dm, "stroma-cap-mail").get("url"), 60, 2) and widget(bob, dm, "stroma-cap-mail")
        dmw = dmw or {}
        check("W6", "Bob's command room (direct message with Stroma) has the E-mail widget too, without a space (D24)",
              dmw.get("url", "").startswith(MAIL_ORIGIN) and "node=" not in dmw.get("url", ""), dmw)

        tree = widget(alice, droom, "stroma-tree").get("url", "")
        plan = {
            "run": RUN, "domain": b.DOMAIN, "room": droom, "dm_room": dm, "mail_url": url, "tree_url": tree,
            "dm_url": dmw.get("url", url), "root": root, "root_name": root_name, "clients": clients,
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

    # W11: disabled: the widget leaves the room.
    s, out = alice.call("capability.disable", {"node": clients, "capability": "mail"})
    gone = b.wait_for(lambda: not widget(alice, droom, "stroma-cap-mail").get("url"), 60, 1)
    layout = alice.state(droom, LAYOUT_TYPE) or {}
    check("W11", "Alice disables mail on Clients: the E-mail widget leaves Dupont's room (empty content) and the "
          "layout; the Tree stays", s == 200 and gone and widget(alice, droom, "stroma-cap-mail") == {}
          and set(layout.get("widgets", {})) == {"stroma-tree"} and widget(alice, droom, "stroma-tree").get("url"),
          {"disable": (s, out), "widget": widget(alice, droom, "stroma-cap-mail"), "layout": layout})


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "prepare":
        prepare()
    elif len(sys.argv) > 1 and sys.argv[1] == "finish":
        finish()
    else:
        sys.exit("usage: widgets.py prepare|finish")
