#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""echo: the bench's test capability (standard library only), with a fake OAuth provider.

  POST /actions/echo.whoami  who asked, the account's field names, sha256(access_token)[:16], whether an API token came
  POST /actions/echo.child   creates a child space through Stroma's API with the bounded token (space.create), then
                             tries space.archive with it (out of the token's scope: refused)
  POST /actions/echo.hide    sets the space's visibility through Stroma's API with the bounded token
                             (space.set_visibility, device-only on the bench): says the status Stroma answered
  POST /events               signed webhooks of changes; GET /received lists them (loopback port, for the series)
  GET  /oauth/authorize      fake provider: redirects at once to redirect_uri?code=…&state=…
  POST /oauth/token          fake provider: a code (once) and the client secret give an access token
Every Stroma request must carry a good Stroma-Signature (401 otherwise); GET /rejected counts the refused ones.
Environment: STROMA_SIGNING_SECRET_FILE, OAUTH_CLIENT_SECRET_FILE, PORT (8090).
"""
import hashlib
import hmac
import json
import os
import secrets
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit


def read(path):
    with open(path, encoding="utf-8") as fh:
        return fh.read().strip()


SECRET = read(os.environ["STROMA_SIGNING_SECRET_FILE"]).encode()
CLIENT_SECRET = read(os.environ["OAUTH_CLIENT_SECRET_FILE"])
lock = threading.Lock()
received = []
rejected = []
codes = {}
imported = []  # stroma-13: data received with a transfer


def verify(header, body):
    if not header:
        return "no signature"
    parts = dict(p.strip().split("=", 1) for p in header.split(",") if "=" in p)
    try:
        ts = int(parts.get("t", ""))
    except ValueError:
        return "malformed signature"
    if abs(time.time() - ts) > 300:
        return "signature too old"
    expected = hmac.new(SECRET, ("%d." % ts).encode() + body, hashlib.sha256).hexdigest()
    return None if hmac.compare_digest(expected, parts.get("v1", "")) else "signature does not match"


def api(call, method, path, body):
    a = call.get("api") or {}
    req = urllib.request.Request(a["url"] + path, data=json.dumps(body).encode(), method=method,
                                 headers={"Content-Type": "application/json", "Authorization": "Bearer " + a["token"]})
    try:
        with urllib.request.urlopen(req, timeout=20) as res:
            return res.status, json.loads(res.read() or b"null")
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read() or b"null")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write("%s %s\n" % (self.command, self.path.split("?")[0]))

    def answer(self, status, value, headers=None):
        data = json.dumps(value).encode()
        self.send_response(status)
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        url = urlsplit(self.path)
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        if url.path == "/healthz":
            return self.answer(200, {"ok": True})
        if url.path == "/received":
            with lock:
                return self.answer(200, {"events": received})
        if url.path == "/rejected":
            with lock:
                return self.answer(200, {"rejected": rejected})
        if url.path == "/transfer/imported":
            with lock:
                return self.answer(200, {"imported": imported})
        if url.path == "/oauth/authorize":
            if q.get("client_id") != "stroma-bench" or not q.get("redirect_uri") or not q.get("state"):
                return self.answer(400, {"error": "invalid_request"})
            code = secrets.token_hex(12)
            with lock:
                codes[code] = q["redirect_uri"]
            target = q["redirect_uri"] + ("&" if "?" in q["redirect_uri"] else "?") + urlencode({"code": code, "state": q["state"]})
            return self.answer(302, {"location": target}, {"Location": target})
        return self.answer(404, {"error": "not found"})

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.path == "/oauth/token":
            form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
            with lock:
                redirect = codes.pop(form.get("code", ""), None)
            if not hmac.compare_digest(form.get("client_secret", ""), CLIENT_SECRET) or redirect is None \
                    or redirect != form.get("redirect_uri"):
                return self.answer(400, {"error": "invalid_grant"})
            return self.answer(200, {"access_token": "fake-at-" + secrets.token_hex(16), "token_type": "Bearer",
                                     "expires_in": 3600, "refresh_token": "fake-rt-" + secrets.token_hex(16)})
        why = verify(self.headers.get("Stroma-Signature"), body)
        if why:
            with lock:
                rejected.append({"path": self.path, "why": why})
            return self.answer(401, {"error": why})
        call = json.loads(body)
        # stroma-13: the capability's own data of a node travels with a transfer (manifest: transfer = true).
        if self.path == "/transfer/export":
            with lock:
                seen = sum(1 for e in received if e.get("key") == call.get("node"))
            return self.answer(200, {"data": {"marker": "echo:%s" % call.get("node"), "events_seen": seen,
                                              "instance": call.get("instance")}})
        if self.path == "/transfer/import":
            with lock:
                imported.append({"node": call.get("node"), "instance": call.get("instance"),
                                 "source": call.get("source"), "package": call.get("package"), "data": call.get("data")})
            return self.answer(200, {"ok": True})
        if self.path == "/events":
            ch = call.get("change", {})
            ev = ch.get("event", {})
            with lock:
                received.append({"seq": call.get("seq"), "type": ev.get("type"), "key": ev.get("key"),
                                 "id": self.headers.get("Stroma-Call-Id")})
            return self.answer(200, {"ok": True})
        account = call.get("account") or {}
        if self.path == "/actions/echo.whoami":
            token = account.get("access_token", "")
            return self.answer(200, {"output": {
                "user": call["actor"]["user"], "fields": sorted(account),
                "token_sha": hashlib.sha256(token.encode()).hexdigest()[:16] if token else None,
                "api_token": bool((call.get("api") or {}).get("token")), "call_id": call["call_id"]}})
        if self.path == "/actions/echo.child":
            inp = call["input"]
            s1, created = api(call, "POST", "/actions/space.create",
                              {"name": inp["name"], "kind": inp["kind"], "parent": call["node"]["id"]})
            node = (created or {}).get("node")
            s2, archived = api(call, "POST", "/actions/space.archive", {"node": node or call["node"]["id"]})
            return self.answer(200, {"output": {"create_status": s1, "node": node, "archive_status": s2,
                                                "archive_code": (archived or {}).get("code")}})
        if self.path == "/actions/echo.hide":
            vis = (call.get("input") or {}).get("visibility") or "private"
            s, out = api(call, "POST", "/actions/space.set_visibility", {"node": call["node"]["id"], "visibility": vis})
            return self.answer(200, {"output": {"visibility_status": s, "visibility_code": (out or {}).get("code"),
                                                "visibility_call": (out or {}).get("call_id"),
                                                "reason": (out or {}).get("reason") or (out or {}).get("error")}})
        if self.path == "/actions/echo.move":
            return self.answer(200, {"output": {"node": call["node"], "to": (call.get("targets") or {}).get("to")}})
        if self.path == "/actions/echo.peek":
            return self.answer(200, {"output": {"user": call["actor"]["user"], "note": "peek-" + call["call_id"]}})
        return self.answer(404, {"error": "unknown action"})


def main():
    port = int(os.environ.get("PORT", "8090"))
    sys.stderr.write("echo listening on :%d\n" % port)
    ThreadingHTTPServer(("0.0.0.0", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
