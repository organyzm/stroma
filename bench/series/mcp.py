#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""MCP series of the Stroma test bench (stroma-10-mcp). Runs on the server, as root, through bench/run.sh --series mcp
(which holds the bench lock). A scripted MCP client (no model) acts as Eve's agent through https://stroma.<domain>/_stroma/mcp,
as a remote MCP client would; Bob's encrypted part runs in the node container of the REQUESTS series
(requests-client.mjs, mode mcp), which stops at each phase for this script.

Alice owns the run's tree (MCP > Website, Intranet; tickets enabled on Website), Bob is a member, Eve is Bob's agent.
  M1  discovery: /_stroma/mcp answers 401 with WWW-Authenticate resource_metadata; the protected resource metadata names
      Stroma's authorization server, whose metadata says PKCE S256, registration, token exchange
  M2  OAuth 2.1 through MAS: a client registers (RFC 7591), Eve signs in at MAS (authorization code + PKCE, upstream and
      downstream), the code is exchanged for an MCP token; initialize answers as Eve
  M3  token exchange: Eve's Matrix OpenID token exchanged for an MCP token; a forged one refused (invalid_grant)
  M4  Bob delegates to Eve from his verified device (tickets.*, space.create, role.* on Website, 2 h); asked through the API
      instead, the same grant waits for his device (202, device-only)
  M5  tools/list follows the delegation: tickets_open, space_create, role_grant listed; access_request (not delegated),
      account_*, capability_enable (write-only account), approval_decide, member_vouch, delegation_* absent; list_actions
      without account.* nor approval.decide
  M6  a delegated action: tickets_open in Website runs (done), the ticket is a task under Website; journaled in Bob's name
      with the agent (actor bob, kind agent, agent eve)
  M7  an action outside the delegation (access.request on Website): held, waiting for Bob (by: self)
  M8  Bob is asked in his encrypted command room and approves from his verified device (client); get_call then says done
  M9  a delegated action on a space outside the delegation (space.create under Intranet): held for Bob too
  M10 beyond Bob's rights (role.grant owner, delegated as role.*): refused by the model
  M11 never for an agent, even by call_action: account.connect and approval.decide denied, journaled
  M12 another agent's token (Dan registers as an agent, signs in): no tool of Bob's delegation, a call for Bob refused (no
      delegation); Eve's API session refused at /_stroma/mcp, her MCP token refused by /_stroma/v1
  M13 Bob revokes from his device: Eve's next call refused (revoked)
  M14 a delegation of a few seconds: a call within it runs, after its deadline refused (expired)
  M15 Postgres: the delegations (revoked by Bob, expired) and Eve's calls in action_calls (actor_agent) with their statuses
  M16 refresh token rotated: a refresh gives a new pair, the old refresh token is refused

Prints one line per check, then RESUME; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/mcp-last.json.
"""
import base64
import hashlib
import html
import html.parser
import http.cookiejar
import json
import os
import re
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

RUN = b.RUN_ID
results = rq.results
check = rq.check
MCP_URL = g.PUBLIC + "/_stroma/mcp"
OAUTH = g.PUBLIC + "/_stroma/oauth"
TE = "urn:ietf:params:oauth:grant-type:token-exchange"
OPENID_TYPE = "urn:stroma:params:oauth:token-type:matrix-openid"
CALLBACK = "http://127.0.0.1:8976/callback"
SHORT = 40  # seconds of the short delegation (M14)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):  # noqa: D401 - urllib's hook
        return None


PLAIN = urllib.request.build_opener(NoRedirect)


def req(method, url, body=None, headers=None, form=None, opener=None, timeout=60):
    data, h = None, dict(headers or {})
    if form is not None:
        data = urllib.parse.urlencode(form).encode()
        h["Content-Type"] = "application/x-www-form-urlencoded"
    elif body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    r = urllib.request.Request(url, data=data, method=method, headers=h)
    try:
        res = (opener or PLAIN).open(r, timeout=timeout)
        status, hdrs, text = res.status, res.headers, res.read()
    except urllib.error.HTTPError as err:
        status, hdrs, text = err.code, err.headers, err.read()
    except (urllib.error.URLError, OSError) as err:
        return 0, {}, {"error": str(err)}
    try:
        value = json.loads(text or b"null")
    except ValueError:
        value = text.decode("utf-8", "replace")
    return status, hdrs, value


def b64url(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


class Mcp:
    """A scripted MCP client (streamable HTTP, JSON answers)."""

    def __init__(self, token):
        self.token, self.sid, self.version, self.n = token, None, None, 0

    def headers(self):
        h = {"Authorization": "Bearer " + self.token, "Accept": "application/json, text/event-stream"}
        if self.sid:
            h["Mcp-Session-Id"] = self.sid
        if self.version:
            h["MCP-Protocol-Version"] = self.version
        return h

    def rpc(self, method, params=None):
        self.n += 1
        s, hd, v = req("POST", MCP_URL, {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params or {}},
                       self.headers())
        if hd and hd.get("Mcp-Session-Id"):
            self.sid = hd.get("Mcp-Session-Id")
        return s, v if isinstance(v, dict) else {"raw": v}

    def init(self):
        s, v = self.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                       "clientInfo": {"name": "stroma-mcp-series", "version": RUN}})
        self.version = ((v or {}).get("result") or {}).get("protocolVersion")
        req("POST", MCP_URL, {"jsonrpc": "2.0", "method": "notifications/initialized"}, self.headers())
        return s, v

    def tools(self):
        s, v = self.rpc("tools/list")
        return [t.get("name") for t in ((v.get("result") or {}).get("tools") or [])]

    def call(self, name, args):
        s, v = self.rpc("tools/call", {"name": name, "arguments": args})
        r = v.get("result") or {}
        return r.get("structuredContent") or {}, bool(r.get("isError")), v


def exchange(person):
    s, openid = person.mx("POST", "/user/%s/openid/request_token" % g.enc(person.id), {})
    return req("POST", OAUTH + "/token", form={
        "grant_type": TE, "subject_token_type": OPENID_TYPE, "subject_token": openid.get("access_token", ""),
        "matrix_server_name": openid.get("matrix_server_name", ""), "resource": MCP_URL})


class FormParser(html.parser.HTMLParser):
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


def mas_sign_in(user, password):
    """OAuth 2.1 from the MCP client's side: register, authorize with PKCE, sign in at MAS, get the code."""
    jar = http.cookiejar.CookieJar()
    op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)
    s, _, reg = req("POST", OAUTH + "/register", {"redirect_uris": [CALLBACK], "client_name": "MCP series " + RUN})
    if s != 201:
        return {"step": "register", "status": s, "body": reg}
    client = reg["client_id"]
    verifier = secrets.token_urlsafe(48)
    challenge = b64url(hashlib.sha256(verifier.encode()).digest())
    state = secrets.token_hex(8)
    q = urllib.parse.urlencode({"response_type": "code", "client_id": client, "redirect_uri": CALLBACK, "state": state,
                                "code_challenge": challenge, "code_challenge_method": "S256", "resource": MCP_URL,
                                "scope": "stroma"})
    s, _, page = req("GET", OAUTH + "/authorize?" + q, opener=op)
    m = re.search(r'href="(/_stroma/oauth/mas\?p=[^"]+)"', page if isinstance(page, str) else "")
    if s != 200 or not m:
        return {"step": "authorize", "status": s}
    method, url, data, trail = "GET", g.PUBLIC + html.unescape(m.group(1)), None, []
    for _ in range(16):
        s, hd, body = req(method, url, form=data, opener=op)
        trail.append("%s %s %s" % (method, s, url.split("?")[0][-60:]))
        if s in (301, 302, 303, 307, 308):
            loc = urllib.parse.urljoin(url, hd.get("Location", ""))
            if loc.startswith(CALLBACK):
                got = dict(urllib.parse.parse_qsl(urllib.parse.urlparse(loc).query))
                if got.get("state") != state or "code" not in got:
                    return {"step": "callback", "got": got, "trail": trail}
                s, _, tok = req("POST", OAUTH + "/token", form={
                    "grant_type": "authorization_code", "code": got["code"], "redirect_uri": CALLBACK,
                    "client_id": client, "code_verifier": verifier, "resource": MCP_URL})
                return {"step": "token", "status": s, "token": tok if isinstance(tok, dict) else {}, "client": client,
                        "iss": got.get("iss"), "trail": trail}
            method, url, data = "GET", loc, None
            continue
        if s == 200 and isinstance(body, str) and "<form" in body:
            p = FormParser()
            p.feed(body)
            forms = [f for f in p.forms if f["method"] == "post" and "logout" not in (f["action"] or "")]
            form = next((f for f in forms if f["password"]), None) or (forms[0] if forms else None)
            if not form:
                return {"step": "page", "status": s, "trail": trail, "body": body[:300]}
            fields = dict(form["inputs"])
            if "username" in fields or form["password"]:
                fields["username"] = user
            if form["password"]:
                fields["password"] = password
            if form["buttons"]:
                fields.setdefault(*form["buttons"][0])
            method, url, data = "POST", urllib.parse.urljoin(url, form["action"] or url), fields
            continue
        return {"step": "unexpected", "status": s, "trail": trail,
                "body": (body[:300] if isinstance(body, str) else body)}
    return {"step": "loop", "trail": trail}


def calls_of_agent(agent_id, since_ms):
    out = b.sql("SELECT coalesce(string_agg(action || ':' || status, ',' ORDER BY at_ms), '') FROM action_calls "
                "WHERE actor_agent = %s AND at_ms >= %d" % (b.q(agent_id), since_ms))
    return out.split(",") if out else []


def main():
    alice, bob, eve, dan = g.Person("alice"), g.Person("bob"), g.Person("eve"), g.Person("dan")
    root, facts, start_ms = None, {}, int(time.time() * 1000)
    state = {}
    try:
        root = g.create(alice, "MCP %s" % RUN, "organization")
        website = g.create(alice, "Website %s" % RUN, "project", root)
        intranet = g.create(alice, "Intranet %s" % RUN, "project", root)
        s, out = alice.call("role.grant", {"node": root, "user": bob.id, "role": "member"})
        s2, en = alice.call("capability.enable", {"node": website, "capability": "tickets"})
        if s != 200 or s2 != 200:
            raise RuntimeError("set-up: %s %s / %s %s" % (s, out, s2, en))

        # M1: discovery.
        s, hd, body = req("POST", MCP_URL, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
        www = (hd or {}).get("WWW-Authenticate", "")
        _, _, prm = req("GET", g.PUBLIC + "/.well-known/oauth-protected-resource/_stroma/mcp")
        _, _, asm = req("GET", g.PUBLIC + "/.well-known/oauth-authorization-server/_stroma/oauth")
        check("M1", "discovery: /_stroma/mcp answers 401 with resource_metadata; the resource names Stroma's authorization "
              "server (PKCE S256, registration, token exchange)",
              s == 401 and "resource_metadata=" in www and prm.get("resource") == MCP_URL
              and prm.get("authorization_servers") == [OAUTH] and asm.get("code_challenge_methods_supported") == ["S256"]
              and asm.get("registration_endpoint") == OAUTH + "/register" and TE in asm.get("grant_types_supported", []),
              {"status": s, "www": www, "prm": prm, "asm": asm})

        # M2: OAuth 2.1 through MAS, as Eve.
        state["mas"] = mas = mas_sign_in("eve", b.SECRETS["PASSWORD_EVE"])
        tok = mas.get("token") or {}
        ok_init = None
        if tok.get("access_token"):
            c = Mcp(tok["access_token"])
            s, v = c.init()
            who = c.call("whoami", {})[0]
            ok_init = (s, who.get("agent"))
        check("M2", "OAuth 2.1 through MAS: client registered, Eve signs in at MAS (code + PKCE both ways), the code gives "
              "an MCP token and a refresh token; whoami answers Eve",
              mas.get("step") == "token" and mas.get("status") == 200 and tok.get("refresh_token")
              and mas.get("iss") == OAUTH and ok_init == (200, eve.id),
              {k: mas.get(k) for k in ("step", "status", "trail", "body", "iss")} | {"init": ok_init})

        # M3: token exchange.
        s, _, t = exchange(eve)
        s_bad, _, bad = req("POST", OAUTH + "/token", form={"grant_type": TE, "subject_token_type": OPENID_TYPE,
                                                            "subject_token": "forged-" + RUN, "matrix_server_name": b.DOMAIN})
        check("M3", "token exchange: Eve's Matrix OpenID token gives an MCP token for /_stroma/mcp (no refresh); a forged "
              "one is refused (invalid_grant)",
              s == 200 and t.get("access_token", "").startswith("stmcp_") and "refresh_token" not in t
              and s_bad == 400 and (bad or {}).get("error") == "invalid_grant", {"t": s, "bad": (s_bad, bad)})
        agent = Mcp(t.get("access_token", ""))
        agent.init()

        # M4 (API part): a grant asked through the API waits for Bob's own device.
        s, held_grant = bob.call("delegation.grant", {"agent": eve.id, "node": website, "actions": ["space.create"]})
        state["api_grant"] = (s, held_grant)

        def on_phase(name, data):
            if name == "delegated":
                return phase_delegated(data)
            if name == "approved":
                return phase_approved()
            if name == "revoked":
                return phase_revoked()
            if name == "short":
                return phase_short(data)
            return {}

        def phase_delegated(data):
            check("M4b", "asked through the API, the same grant waits for Bob's own device (202 held, device-only)",
                  state["api_grant"][0] == 202 and "device" in (state["api_grant"][1].get("reason") or ""),
                  state["api_grant"])
            names = agent.tools()
            acts, _, _ = agent.call("list_actions", {})
            listed = [a.get("name") for a in acts.get("actions", [])]
            state["tools"] = names
            check("M5", "tools/list follows the delegation: tickets_open, space_create, role_grant listed; access_request "
                  "(not delegated), account_*, action_enable (formerly capability_enable), approval_decide, member_vouch, delegation_* absent; "
                  "list_actions has neither account.* nor approval.decide",
                  all(n in names for n in ("tickets_open", "space_create", "role_grant", "call_action", "get_call"))
                  and not any(n in names for n in ("access_request", "account_set", "account_connect", "action_enable", "capability_enable",
                                                   "approval_decide", "member_vouch", "delegation_grant",
                                                   "delegation_revoke", "agent_register"))
                  and "tickets.open" in listed and not any(a.startswith("account.") for a in listed)
                  and "approval.decide" not in listed and "action.enable" not in listed and "capability.enable" not in listed,
                  {"tools": names, "actions": listed})
            r, err, raw = agent.call("tickets_open", {"node": website, "title": "Ticket %s" % RUN})
            state["ticket"] = r
            row = b.sql("SELECT actor || ',' || actor_kind || ',' || coalesce(actor_agent, '') || ',' || status FROM "
                        "action_calls WHERE call_id = %s" % b.q(r.get("call_id") or "-"))
            s, tree = alice.api("GET", "/tree?root=%s" % website)
            tickets = [n for n in tree.get("nodes", []) if n.get("name") == "Ticket %s" % RUN]
            check("M6", "a delegated action: tickets_open in Website runs (done), the ticket is a task under Website, "
                  "journaled in Bob's name with the agent",
                  not err and r.get("status") == "done" and row == "%s,agent,%s,done" % (bob.id, eve.id)
                  and len(tickets) == 1 and tickets[0].get("kind") == "task", {"r": r, "row": row, "tickets": tickets})
            r, err, _ = agent.call("call_action", {"action": "access.request",
                                                   "input": {"node": website, "reason": "MCP series " + RUN}})
            state["held"] = r.get("call_id")
            hrow = b.sql("SELECT state || ',' || approver::text FROM held_calls WHERE call_id = %s" % b.q(r.get("call_id") or "-"))
            check("M7", "an action outside the delegation (access.request on Website): held, waiting for Bob (by: self)",
                  not err and r.get("status") == "held" and "outside what %s delegated" % bob.id in (r.get("reason") or "")
                  and hrow.startswith("pending,") and bob.id in hrow, {"r": r, "held": hrow})
            return {"held": state["held"]}

        def phase_approved():
            r, err, _ = agent.call("get_call", {"call_id": state.get("held") or "-", "wait_seconds": 30})
            check("M8b", "get_call: the call Bob approved is done (journal held → done)", r.get("status") == "done", r)
            r, err, _ = agent.call("space_create", {"name": "Wiki %s" % RUN, "kind": "project", "parent": intranet})
            check("M9", "a delegated action on a space outside the delegation (space.create under Intranet): held for Bob",
                  r.get("status") == "held" and "outside" in (r.get("reason") or ""), r)
            r, err, _ = agent.call("role_grant", {"node": website, "user": "@carla:%s" % b.DOMAIN, "role": "owner"})
            check("M10", "beyond Bob's rights (role.grant owner, delegated as role.*): refused by the model",
                  err and r.get("code") == "refused", r)
            r1, e1, _ = agent.call("call_action", {"action": "account.connect", "input": {
                "capability": "echo", "account": {"token": "never-" + RUN}}})
            r2, e2, _ = agent.call("call_action", {"action": "approval.decide", "input": {
                "call": state.get("held") or "x", "decision": "approve"}})
            secret_seen = b.sql("SELECT count(*) FROM action_calls WHERE input::text LIKE %s" % b.q("%never-" + RUN + "%"))
            check("M11", "never for an agent, even by call_action: account.connect and approval.decide denied (journaled, the "
                  "secret as [secret])", e1 and r1.get("code") == "denied" and e2 and r2.get("code") == "denied"
                  and "never" in (r1.get("error") or "") and "never approves" in (r2.get("error") or "")
                  and secret_seen == "0", {"account": r1, "decide": r2, "secret_rows": secret_seen})
            # Another agent: Dan registers as an agent and signs in.
            s_reg, reg = dan.call("agent.register", {"note": "MCP series " + RUN})
            s, _, td = exchange(dan)
            other = Mcp(td.get("access_token", ""))
            other.init()
            dnames = other.tools()
            r, err, _ = other.call("call_action", {"action": "space.create", "on_behalf_of": bob.id,
                                                   "input": {"name": "Dan %s" % RUN, "kind": "task", "parent": website}})
            s_api_at_mcp, _, _ = req("POST", MCP_URL, {"jsonrpc": "2.0", "id": 1, "method": "ping"},
                                     {"Authorization": "Bearer " + (eve.session or "")})
            s_mcp_at_api, _ = b.http("GET", g.API + "/whoami", token=agent.token)
            check("M12", "another agent's token (Dan, registered agent): no tool of Bob's delegation, a call for Bob refused "
                  "(no delegation); Eve's API session refused at /_stroma/mcp, her MCP token refused by the API",
                  s_reg == 200 and "space_create" not in dnames and "tickets_open" not in dnames and err
                  and r.get("code") == "no_delegation" and s_api_at_mcp == 401 and s_mcp_at_api == 401,
                  {"reg": (s_reg, reg), "tools": dnames, "r": r, "api_at_mcp": s_api_at_mcp, "mcp_at_api": s_mcp_at_api})
            dan.call("agent.unregister", {})
            return {}

        def phase_revoked():
            r, err, _ = agent.call("space_create", {"name": "Revoked %s" % RUN, "kind": "deliverable", "parent": website})
            check("M13", "Bob revokes from his device: Eve's next call is refused (revoked), journaled",
                  err and r.get("code") == "denied" and "revoked" in (r.get("error") or ""), r)
            return {}

        def phase_short(data):
            d2 = (data.get("d2") or {}).get("output") or {}
            r1, e1, _ = agent.call("space_create", {"name": "Short %s" % RUN, "kind": "deliverable", "parent": website})
            wait = (d2.get("expires_at_ms", 0) / 1000.0) - time.time() + 2
            time.sleep(max(0, min(wait, SHORT + 5)))
            r2, e2, _ = agent.call("space_create", {"name": "Expired %s" % RUN, "kind": "deliverable", "parent": website})
            check("M14", "a delegation of %d s: a call within it runs, after its deadline refused (expired)" % SHORT,
                  not e1 and r1.get("status") == "done" and e2 and r2.get("code") == "denied"
                  and "expired" in (r2.get("error") or ""), {"within": r1, "after": r2, "d2": d2})
            return {}

        rq.node_client()
        plan = {"mode": "mcp", "ns": g.NS, "rooms": {}, "root": root, "website": website, "agent": eve.id,
                "short": "%ds" % SHORT}
        _, plan["rooms"][bob.user], _ = rq.secure_room(bob)
        if plan["rooms"][bob.user]:
            g.accept(bob, plan["rooms"][bob.user])
        facts = rq.run_client(plan, users=("bob",), on_phase=on_phase)

        # M15: Postgres.
        rows = b.sql("SELECT coalesce(string_agg(CASE WHEN revoked_at_ms IS NOT NULL THEN 'revoked:' || revoked_by "
                     "WHEN expires_at_ms < (extract(epoch from now()) * 1000)::bigint THEN 'expired' ELSE 'live' END, ',' "
                     "ORDER BY created_at_ms), '') FROM delegations WHERE delegator = %s AND agent = %s AND created_at_ms >= %d"
                     % (b.q(bob.id), b.q(eve.id), start_ms))
        calls = calls_of_agent(eve.id, start_ms)
        check("M15", "Postgres: the run's delegations (revoked by Bob, then expired) and Eve's calls in action_calls "
              "(actor_agent) with their statuses: done, held then done, refused, denied",
              rows == "revoked:%s,expired" % bob.id and "tickets.open:done" in calls and "access.request:done" in calls
              and "space.create:held" in calls and "role.grant:refused" in calls
              and "approval.decide:denied" in calls and "account.connect:denied" in calls and calls.count("space.create:denied") >= 2,
              {"delegations": rows, "calls": calls})

        # M16: refresh rotation (from M2).
        rt = ((state.get("mas") or {}).get("token") or {}).get("refresh_token")
        client = (state.get("mas") or {}).get("client")
        s1, _, n1 = req("POST", OAUTH + "/token", form={"grant_type": "refresh_token", "refresh_token": rt or "-",
                                                         "client_id": client or "-"})
        s2, _, n2 = req("POST", OAUTH + "/token", form={"grant_type": "refresh_token", "refresh_token": rt or "-",
                                                         "client_id": client or "-"})
        check("M16", "refresh token rotated: a refresh gives a new access and refresh token, the old refresh token is then "
              "refused", rt and s1 == 200 and n1.get("refresh_token") not in (None, rt) and n1.get("access_token")
              and s2 == 400 and n2.get("error") == "invalid_grant", {"first": s1, "again": (s2, n2)})
    except Exception as err:  # noqa: BLE001
        check("M99", "the series ran to the end", False, repr(err))
    finally:
        if root:
            alice.call("space.archive", {"node": root})
        for p in (alice, bob, eve, dan):
            p.logout()
    ok = sum(1 for x in results if x["ok"])
    with open(os.path.join(b.HOME, "state", "mcp-last.json"), "w") as f:
        json.dump({"run": RUN, "results": results, "facts": facts}, f, indent=1)
    print("RESUME MCP: %d/%d ok" % (ok, len(results)), flush=True)
    sys.exit(0 if results and ok == len(results) else 1)


if __name__ == "__main__":
    main()
