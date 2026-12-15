#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""CAPABILITIES series of the Stroma test bench (stroma-07-capabilities). Runs on the server, as root, through
bench/run.sh --series capabilities (which holds the bench lock). The encrypted part runs in the node container of the
REQUESTS series (requests-client.mjs, mode capabilities).

Two capabilities run on the bench (bench/compose.yaml): mail (examples/capabilities/send-email, Python, sends through
Mailpit; approval by manage in its manifest) and echo (bench/capabilities/echo: per-user accounts by a fake OAuth
provider, a call back to the graph with a bounded token, webhooks of changes). Alice owns the run's tree
(Caps > Clients > Dupont > Lab), Bob is a member, Carla a guest.
  C1  the manifests are loaded: mail.send and echo.* are in the one catalog, with their target and permission
  C2  mail not enabled yet: Bob's mail.send refused by the capability Gate, nothing sent
  C3  Alice enables mail on Clients with the mailbox's account (write-only): done, the answer has field names only
  C4  inherited: on Dupont mail holds from Clients with its account (field names, never the value); Bob's dry run
      says held (manage, Alice) and which account would be used (secrets impact)
  C5-C7 (encrypted client) Bob asks mail.send from his verified device: held; Alice approves: done; Bob told
  C8  Mailpit: exactly one e-mail, to the client, from the space's sender, with the call ID as header
  C9  replays: Alice's second yes answers as the first; the same call sent again to the capability, signed, answers
      the first result: still one e-mail
  C10 signatures: a changed body, an old timestamp, no signature: refused by the capability (401), nothing sent
  C11 Alice (manage) sends at once, nobody asked; a second instance (support, on Dupont) sends from its own sender
  C12 disabled below: capability.disable on Lab, mail.send refused there
  C13 a secret in a message is refused (encrypted room and direct message): set it through the API
  C14 OAuth: Bob connects his echo account (fake provider): stored, listed by field names only
  C15 echo.whoami: Bob's call carries his own account (hash of the token checked), Carla without one fails
  C16 callback: echo.child creates a space through the API with Bob's bounded token, as Bob; space.archive with the
      same token refused (out of scope)
  C17 webhook: the archive of that space reaches echo, signed (node.archived), none refused
  C18 secrets nowhere: not in action_calls, held_calls, the daemon's logs, Synapse's events; sealed in Postgres
  C19 the device proof of a call (D123): Bob, owner of a folder, sends echo.hide from his verified device: the
      capability's space.set_visibility (device-only on the bench) runs at once, journaled as carried by that call;
      the same through the API: held for his own device; from his device on Dupont (no manage): refused (no elevation)

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/capabilities-last.json.
"""
import hashlib
import hmac
import json
import os
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
import requests as rq  # noqa: E402
import devices  # noqa: E402  (a person's verified device: structured requests)

RUN = b.RUN_ID
results = rq.results
check = rq.check
MAILPIT = "http://127.0.0.1:" + b.CONF["STROMA_MAILPIT_LOCAL_PORT"]
SENDMAIL = "http://127.0.0.1:" + b.CONF["STROMA_SENDMAIL_LOCAL_PORT"]
ECHO = "http://127.0.0.1:" + b.CONF["STROMA_ECHO_LOCAL_PORT"]
SECRET = "s3cret-%s-%s" % (RUN, secrets.token_hex(6))
# The bench's own Mailpit, by its alias (the send-email service is also on the shared traefik network).
MAILPIT_HOST = "%s-mailpit" % b.CONF["STROMA_BENCH_NAME"]
SMTP = "smtp://bench:%s@%s:1025" % (SECRET, MAILPIT_HOST)
TO = "client-%s@bakery.example" % RUN


def mails(subject):
    s, body = b.http("GET", MAILPIT + "/api/v1/messages?limit=200")
    return [m for m in body.get("messages", []) if m.get("Subject") == subject] if s == 200 else []


def headers_of(mail_id):
    s, body = b.http("GET", MAILPIT + "/api/v1/message/%s/headers" % mail_id)
    return body if s == 200 else {}


def sign(body, ts=None):
    ts = int(time.time()) if ts is None else ts
    key = b.SECRETS["CAPABILITY_MAIL_SIGNING"].encode()
    return "t=%d,v1=%s" % (ts, hmac.new(key, ("%d." % ts).encode() + body, hashlib.sha256).hexdigest())


def raw_post(url, body, headers):
    req = urllib.request.Request(url, data=body, method="POST", headers={"Content-Type": "application/json", **headers})
    try:
        with urllib.request.urlopen(req, timeout=30) as res:
            return res.status, json.loads(res.read() or b"null")
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read() or b"null")


def get_no_redirect(url):
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *a, **k):
            return None
    opener = urllib.request.build_opener(NoRedirect)
    try:
        with opener.open(url, timeout=20) as res:
            return res.status, dict(res.headers), res.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:
        return err.code, dict(err.headers), err.read().decode("utf-8", "replace")


def main():
    alice, bob, carla = g.Person("alice"), g.Person("bob"), g.Person("carla")
    root = None
    try:
        root = g.create(alice, "Caps %s" % RUN, "organization")
        clients = g.create(alice, "Clients %s" % RUN, "folder", root)
        dupont = g.create(alice, "Dupont %s" % RUN, "project", clients)
        lab = g.create(alice, "Lab %s" % RUN, "deliverable", dupont)
        for who, role in ((bob, "member"), (carla, "guest")):
            s, out = alice.call("role.grant", {"node": root, "user": who.id, "role": role})
            if s != 200:
                raise RuntimeError("grant: %s %s" % (s, out))

        # C1: the catalog.
        s, cat = bob.api("GET", "/actions")
        acts = {a["name"]: a for a in cat.get("actions", [])}
        s2, caps = bob.api("GET", "/capabilities")
        names = {c["name"]: c for c in caps.get("capabilities", [])}
        mail = names.get("mail", {})
        check("C1", "manifests loaded: mail.send and echo.whoami/echo.child in the one catalog (target node, the permission "
              "required); mail: space account, approval by manage; echo: user account by OAuth",
              s == 200 and "mail.send" in acts and "echo.child" in acts and "capability.enable" in acts
              and acts["mail.send"]["input_schema"]["x-stroma"]["targets"][0]["permission"] == "contribute"
              and mail.get("account") == "space" and mail.get("actions", [{}])[0].get("approval", {}).get("by") == "manage"
              and names.get("echo", {}).get("account") == "user" and names.get("echo", {}).get("oauth"),
              {"actions": sorted(acts), "caps": caps})

        # C2: not enabled.
        subject1 = "Devis %s" % RUN
        s, out = bob.call("mail.send", {"node": dupont, "to": TO, "subject": subject1})
        check("C2", "mail not enabled: Bob's mail.send refused by the capability Gate (denied, not enabled), nothing sent",
              s == 403 and out.get("status") == "denied" and "not enabled" in out.get("error", "") and not mails(subject1),
              (s, out))

        # C3: enabled with its account.
        sender = "studio-%s@%s" % (RUN, b.DOMAIN)
        s, out = alice.call("capability.enable", {"node": clients, "capability": "mail", "settings": {"from": sender},
                                                  "account": {"smtp_url": SMTP}})
        check("C3", "Alice enables mail on Clients with the mailbox (write-only account): done, the answer names the field, "
              "never the value", s == 200 and out.get("output", {}).get("account_fields") == ["smtp_url"]
              and SECRET not in json.dumps(out), (s, out))

        # C4: inherited, never shown; the dry run.
        s, at = bob.api("GET", "/capabilities/at/" + dupont)
        m = [c for c in at.get("capabilities", []) if c["capability"] == "mail"]
        s2, pv = bob.api("POST", "/preview/mail.send", {"node": dupont, "to": TO, "subject": subject1})
        gate = pv.get("gate") or {}
        used = [i for i in pv.get("impacts", []) if i.get("kind") == "secrets.used"]
        check("C4", "on Dupont mail holds from Clients with its account (set on Clients, field smtp_url; no value); Bob's dry "
              "run: held for manage (Alice asked) and the account it would use, never its value",
              s == 200 and len(m) == 1 and m[0]["enabled"] and m[0]["account"]["fields"] == ["smtp_url"]
              and m[0]["settings"].get("from") == sender and SECRET not in json.dumps(at)
              and s2 == 200 and gate.get("decision") == "hold" and gate.get("approvers") == [alice.id]
              and used and "smtp_url" in used[0]["summary"] and SECRET not in json.dumps(pv) and not mails(subject1),
              {"at": at, "preview": pv})

        # C5-C7: the encrypted client.
        rooms = {}
        for p in (alice, bob):
            _, rooms[p.user], _ = rq.secure_room(p)
            if rooms[p.user]:
                g.accept(p, rooms[p.user])
        rq.node_client()
        plan = {"mode": "capabilities", "ns": g.NS, "rooms": rooms, "root": root, "dupont": dupont, "to": TO,
                "subject": subject1}
        facts = rq.run_client(plan, users=("alice", "bob"))
        call = facts.get("mail_call") or "-"

        # C8: Mailpit.
        got = b.wait_for(lambda: mails(subject1), 30, 1) or []
        hdr = headers_of(got[0]["ID"]) if got else {}
        check("C8", "Mailpit: exactly one e-mail, to the client, from the space's sender, header X-Stroma-Call-Id = the call",
              len(got) == 1 and got[0]["To"][0]["Address"] == TO and got[0]["From"]["Address"] == sender
              and hdr.get("X-Stroma-Call-Id") == [call], {"mails": got, "headers": hdr, "call": call})

        # C9: replays.
        again = facts.get("again") or {}
        body = json.dumps({"v": 1, "call_id": call, "action": "mail.send", "capability": "mail", "instance": "default",
                           "node": {"id": dupont}, "actor": {"user": bob.id, "kind": "person"},
                           "input": {"node": dupont, "to": TO, "subject": subject1}, "settings": {"from": sender},
                           "account": {"smtp_url": SMTP}, "api": None, "at_ms": 0}).encode()
        rs, rout = raw_post(SENDMAIL + "/actions/mail.send", body, {"Stroma-Signature": sign(body), "Stroma-Call-Id": call})
        time.sleep(2)
        check("C9", "replays: Alice's second yes answers as the first; the same call sent again to the capability (signed) "
              "answers the first result; still one e-mail",
              again.get("status") == "done" and rs == 200 and rout.get("replayed") is True and len(mails(subject1)) == 1,
              {"again": again, "replay": (rs, rout), "mails": len(mails(subject1))})

        # C10: signatures.
        subject_t = "Tampered %s" % RUN
        good = json.dumps({"v": 1, "call_id": "t1-" + RUN, "actor": {"user": bob.id}, "input": {"node": dupont, "to": TO,
                           "subject": subject_t}, "settings": {"from": sender}, "account": {"smtp_url": SMTP}}).encode()
        changed = good.replace(TO.encode(), b"attacker@evil.example")
        a1 = raw_post(SENDMAIL + "/actions/mail.send", changed, {"Stroma-Signature": sign(good), "Stroma-Call-Id": "t1-" + RUN})
        a2 = raw_post(SENDMAIL + "/actions/mail.send", good, {"Stroma-Signature": sign(good, int(time.time()) - 3600),
                                                              "Stroma-Call-Id": "t1-" + RUN})
        a3 = raw_post(SENDMAIL + "/actions/mail.send", good, {"Stroma-Call-Id": "t1-" + RUN})
        time.sleep(2)
        check("C10", "signatures: a changed body, an hour-old timestamp, no signature: each refused by the capability (401), "
              "nothing sent", a1[0] == 401 and a2[0] == 401 and a3[0] == 401 and not mails(subject_t), (a1, a2, a3))

        # C11: Alice sends at once; a second instance.
        subject2 = "Direct %s" % RUN
        s, out = alice.call("mail.send", {"node": dupont, "to": TO, "subject": subject2, "text": "from Alice"})
        support = "support-%s@%s" % (RUN, b.DOMAIN)
        s2, out2 = alice.call("capability.enable", {"node": dupont, "capability": "mail", "instance": "support",
                                                    "settings": {"from": support}, "account": {"smtp_url": SMTP}})
        subject3 = "Support %s" % RUN
        s3, out3 = alice.call("mail.send", {"node": dupont, "instance": "support", "to": TO, "subject": subject3})
        m2 = b.wait_for(lambda: mails(subject2), 30, 1) or []
        m3 = b.wait_for(lambda: mails(subject3), 30, 1) or []
        check("C11", "Alice (manage) sends at once, nobody asked; a second instance (support, on Dupont) sends from its own "
              "sender; without instance= the default one (Clients) still holds",
              s == 200 and out.get("status") == "done" and len(m2) == 1 and m2[0]["From"]["Address"] == sender
              and s2 == 200 and s3 == 200 and len(m3) == 1 and m3[0]["From"]["Address"] == support,
              {"direct": (s, out), "enable": (s2, out2), "support": (s3, out3)})

        # C12: disabled below.
        s, out = alice.call("capability.disable", {"node": lab, "capability": "mail"})
        s2, out2 = alice.call("mail.send", {"node": lab, "to": TO, "subject": "Lab %s" % RUN})
        check("C12", "capability.disable on Lab: mail.send refused there (the nearest installation decides)",
              s == 200 and s2 == 403 and "not enabled" in out2.get("error", ""), {"disable": (s, out), "send": (s2, out2)})

        # C13: secrets never in a message.
        dm = g.command_room(bob)
        reply = g.ask(bob, dm, '!account.set node=%s capability=mail account={"smtp_url":"smtp://x:dm-secret@y"}' % dupont,
                      "not run here", timeout=60)
        sa = facts.get("secret_answer") or {}
        check("C13", "a secret in a message is refused in the command center (a one-time link instead); in the direct "
              "message nothing runs at all",
              reply is not None and "not run here" in reply.get("body", "") and sa.get("status") == "bad"
              and "secrets are never sent" in (sa.get("reason") or ""),
              {"dm": reply, "encrypted": sa})

        # C14: OAuth.
        s, con = bob.api("POST", "/accounts/echo/connect", {})
        st, hdrs, _ = get_no_redirect(con.get("authorize_url", "http://127.0.0.1:9/"))
        location = hdrs.get("Location", "")
        back = location.replace(g.PUBLIC + "/_stroma/v0", g.API)
        cs, _, page = get_no_redirect(back) if back.startswith(g.API) else (0, {}, "")
        s2, accts = bob.api("GET", "/accounts")
        echo_acct = [a for a in accts.get("accounts", []) if a["capability"] == "echo"]
        check("C14", "OAuth: Bob connects his echo account (fake provider: authorize, back to Stroma, code exchanged): stored, "
              "listed by field names only",
              s == 200 and st == 302 and cs == 200 and "Connected" in page and len(echo_acct) == 1
              and "access_token" in echo_acct[0]["fields"] and "fake-at-" not in json.dumps(accts),
              {"connect": con, "authorize": (st, location), "callback": (cs, page[:200]), "accounts": accts})

        # C15: whoami.
        s, out = alice.call("capability.enable", {"node": root, "capability": "echo"})
        s1, who = bob.call("echo.whoami", {"node": dupont})
        s2, who_c = carla.call("echo.whoami", {"node": dupont})
        w = who.get("output", {})
        check("C15", "echo.whoami: Bob's call carries his own account (access_token among the fields, its hash only in the "
              "output); Carla, who connected none, fails with the reason",
              s == 200 and s1 == 200 and w.get("user") == bob.id and "access_token" in w.get("fields", [])
              and len(w.get("token_sha") or "") == 16 and w.get("api_token") is True
              and s2 >= 400 and "has not connected" in who_c.get("error", ""), {"enable": (s, out), "bob": who, "carla": who_c})

        # C16: callback.
        s, ch = bob.call("echo.child", {"node": dupont, "name": "Child %s" % RUN, "kind": "deliverable"})
        o = ch.get("output", {})
        child = o.get("node") or "-"
        row = b.sql("SELECT actor || ',' || status FROM action_calls WHERE action = 'space.create' AND output->>'node' = %s"
                    % b.q(child))
        check("C16", "callback: echo.child creates a space through the API with Bob's bounded token, journaled as Bob; "
              "space.archive with the same token refused (out of scope)",
              s == 200 and o.get("create_status") == 200 and row == "%s,done" % bob.id
              and o.get("archive_status") == 403 and o.get("archive_code") == "out_of_scope", {"child": ch, "row": row})

        # C17: webhook.
        s, out = alice.call("space.archive", {"node": child})
        key = child.split("~")[-1]

        def arrived():
            st_, got_ = b.http("GET", ECHO + "/received")
            return [e for e in got_.get("events", []) if e.get("type") == "node.archived" and e.get("key") == key]
        ev = b.wait_for(arrived, 40, 1) or []
        _, rej = b.http("GET", ECHO + "/rejected")
        check("C17", "webhook: the archive of that space reaches echo, signed (node.archived, idempotency key change-<seq>); "
              "no webhook refused", s == 200 and len(ev) >= 1 and (ev[0].get("id") or "").startswith("change-")
              and not [r for r in rej.get("rejected", []) if r.get("path") == "/events"], {"archive": (s, out), "events": ev,
                                                                                          "rejected": rej})

        # C19: the device proof of a call carried to its sub-calls (D123).
        hide = g.create(alice, "Hide %s" % RUN, "folder", clients)
        sg, og = alice.call("role.grant", {"node": hide, "user": bob.id, "role": "owner"})
        s_api, by_api = bob.call("echo.hide", {"node": hide, "visibility": "internal"})
        api_out = by_api.get("output") or {}
        answers = devices.send(bob, [{"action": "echo.hide", "input": {"node": hide, "visibility": "internal"}},
                                     {"action": "echo.hide", "input": {"node": dupont, "visibility": "private"}}])
        mine, other = (answers + [{}, {}])[:2]
        mine_out, other_out = (mine or {}).get("output") or {}, (other or {}).get("output") or {}
        proof = b.sql("SELECT coalesce(actor_proof->>'via', '-') || ',' || coalesce(actor_proof->>'call', '-') || ',' || "
                      "actor || ',' || status FROM action_calls WHERE call_id = %s"
                      % b.q(mine_out.get("visibility_call") or "-"))
        vis = b.sql("SELECT visibility FROM node_visibility WHERE node = %s" % b.q(hide.split("~")[-1]))
        check("C19", "the device proof of a call: Bob's echo.hide from his device makes his folder internal at once (the "
              "sub-call journaled as carried by that call); through the API held for his device; on Dupont (no manage) "
              "refused from his device too",
              sg == 200 and s_api == 200 and api_out.get("visibility_status") == 202
              and (mine or {}).get("status") == "done" and mine_out.get("visibility_status") == 200
              and proof == "carried,%s,%s,done" % ((mine or {}).get("call_id"), bob.id) and vis == "internal"
              and (other or {}).get("status") == "done" and other_out.get("visibility_status") == 403,
              {"grant": (sg, og), "api": (s_api, by_api), "device": answers, "proof": proof, "visibility": vis})

        # C18: secrets nowhere.
        def count(q):
            return b.sql(q)
        pat = b.q("%" + SECRET + "%")
        in_calls = count("SELECT count(*) FROM action_calls WHERE input::text LIKE %s OR coalesce(output::text, '') LIKE %s "
                         "OR coalesce(reason, '') LIKE %s" % (pat, pat, pat))
        in_held = count("SELECT count(*) FROM held_calls WHERE input::text LIKE %s" % pat)
        redacted = count("SELECT count(*) FROM action_calls WHERE action IN ('capability.enable', 'action.enable') "
                         "AND input->>'account' = '[secret]' "
                         "AND input->>'node' IN (%s, %s)" % (b.q(clients), b.q(dupont)))
        sealed = count("SELECT count(*) FROM capability_secrets WHERE capability = 'mail' AND position(convert_to(%s, 'UTF8') in "
                       "sealed) > 0" % b.q(SECRET))
        rows = count("SELECT count(*) FROM capability_secrets WHERE capability = 'mail' AND owner IN (%s, %s)"
                     % (b.q(clients.split("~")[-1]), b.q(dupont.split("~")[-1])))
        logs = b.dc("logs", "--no-color", "--since", "30m", "stroma", "capability-send-email", "capability-echo").stdout
        syn = b.dc("exec", "-T", "postgres", "psql", "-U", "bench", "-d", "synapse", "-At", "-c",
                   "SELECT count(*) FROM event_json WHERE json LIKE %s" % pat).stdout.strip()
        check("C18", "secrets nowhere: not in action_calls (capability.enable journaled with account = [secret]), held_calls, "
              "the logs of the daemon and capabilities, Synapse's events; sealed in Postgres (2 rows, value not in clear)",
              in_calls == "0" and in_held == "0" and redacted == "2" and sealed == "0" and rows == "2"
              and SECRET not in logs and "fake-at-" not in logs and syn == "0",
              {"calls": in_calls, "held": in_held, "redacted": redacted, "sealed": sealed, "rows": rows,
               "logs": SECRET in logs, "synapse": syn})
    except Exception as err:  # noqa: BLE001
        check("C99", "the series ran to the end", False, repr(err))
    finally:
        if root:
            alice.call("space.archive", {"node": root})
        for p in (alice, bob, carla):
            p.logout()
    ok = sum(1 for x in results if x["ok"])
    with open(os.path.join(b.HOME, "state", "capabilities-last.json"), "w") as f:
        json.dump({"run": RUN, "results": results}, f, indent=1)
    print("RESUME CAPABILITIES: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


if __name__ == "__main__":
    main()
