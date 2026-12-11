#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""mcp-client: the tools of a remote MCP server as a Stroma capability (Python standard library only).

One process per fiche (FICHE_DIR: capability.toml and mcp.toml, see mcp_client.py). Stroma calls, signed:
  POST /actions/<name>.read   {tool, arguments?}  a tool the fiche (or a review) classes read: no approval, its output
                              private in the manifest (given to the caller only)
  POST /actions/<name>.write  {tool, arguments?}  a tool classed write; the manifest asks approval {by: self,
                              when: agent}: an agent's call waits for its person, a person's runs at once
  POST /actions/<name>.tools  {}                  what is exposed (read, write), what waits for a review (new,
                              modified, unpinned) and what the server no longer offers
Each call opens an MCP session with the caller's account (account.<token_field>, e.g. an OAuth access token Stroma
connected: account = "user", or a key set on a space: account = "space"), lists the server's tools, compares each
one's fingerprint with the frozen list and the installation's reviews (settings.reviewed), and calls only an exposed
tool of the action's class. A write is done once per call ID (STATE_DIR/done.jsonl: a replay answers the first result);
nothing of the account nor of the outputs is logged. Errors: 4xx {"error": "<code>: <message>"} (never retried by
Stroma): account_missing, account_refused, tool_unknown, tool_not_reviewed, tool_changed, wrong_class, tool_error,
mcp_unreachable, mcp_failed, mcp_error.

Environment: FICHE_DIR, STROMA_SIGNING_SECRET or STROMA_SIGNING_SECRET_FILE, PORT (8090), STATE_DIR (/data),
MCP_URL (the operator's: another URL than the fiche's, e.g. a bench's fake server), MCP_TIMEOUT (20 seconds).
"""
import hashlib
import hmac
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mcp_client as mc  # noqa: E402

TOLERANCE = 300


def signing_secret():
    if os.environ.get("STROMA_SIGNING_SECRET"):
        return os.environ["STROMA_SIGNING_SECRET"].encode()
    with open(os.environ["STROMA_SIGNING_SECRET_FILE"], encoding="utf-8") as fh:
        return fh.read().strip().encode()


def verify(secret, header, body, now=None):
    """Stroma-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>." + body>, at most 5 minutes old."""
    parts = dict(p.split("=", 1) for p in (header or "").split(",") if "=" in p)
    try:
        t = int(parts.get("t", ""))
    except ValueError:
        return False
    if abs((now or time.time()) - t) > TOLERANCE:
        return False
    want = hmac.new(secret, b"%d." % t + body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(want, parts.get("v1", ""))


class Capability:
    """What the HTTP handler calls: one fiche, its server, the writes already done."""

    def __init__(self, fiche, url=None, state_dir=None, timeout=20, opener=None):
        self.fiche = fiche
        self.url = url or fiche.url
        self.timeout = timeout
        self.opener = opener
        self.done_file = os.path.join(state_dir, "done.jsonl") if state_dir else None
        self.lock = threading.Lock()
        self.done = {}
        if self.done_file and os.path.exists(self.done_file):
            for line in open(self.done_file, encoding="utf-8"):
                try:
                    d = json.loads(line)
                    self.done[d["call_id"]] = (d["status"], d["answer"])
                except (ValueError, KeyError):
                    continue

    def remember(self, call_id, status, answer):
        self.done[call_id] = (status, answer)
        if self.done_file:
            with open(self.done_file, "a", encoding="utf-8") as fh:
                fh.write(json.dumps({"call_id": call_id, "status": status, "answer": answer}) + "\n")

    def session(self, call):
        account = call.get("account") or {}
        token = account.get(self.fiche.token_field) if isinstance(account, dict) else None
        if not isinstance(token, str) or not token:
            how = "connect your account" if self.fiche.account == "user" else "an administrator sets its account"
            raise mc.McpError("account_missing", "no %s account here: %s" % (self.fiche.name, how), 409)
        s = mc.Session(self.url, token, timeout=self.timeout, opener=self.opener)
        s.initialize()
        return s

    def handle(self, call):
        """(status, answer) for one call of Stroma (already verified)."""
        action = call.get("action", "")
        prefix = self.fiche.name + "."
        verb = action[len(prefix):] if action.startswith(prefix) else ""
        if verb not in ("read", "write", "tools"):
            return 404, {"error": "unknown_action: %s" % action}
        call_id = call.get("call_id", "")
        if verb == "write":
            with self.lock:
                if call_id in self.done:
                    return self.done[call_id]
                status, answer = self._run(verb, call)
                if status < 500:
                    self.remember(call_id, status, answer)
                return status, answer
        return self._run(verb, call)

    def _run(self, verb, call):
        inp = call.get("input") or {}
        s = None
        try:
            s = self.session(call)
            live = s.list_tools()
            exposed, pending, missing = mc.review(self.fiche, live, call.get("settings"))
            if verb == "tools":
                return 200, {"output": {
                    "capability": self.fiche.name,
                    "exposed": [{"name": n, "class": e["class"], "fingerprint": e["fingerprint"], "source": e["source"],
                                 "description": e["tool"].get("description", ""),
                                 "inputSchema": e["tool"].get("inputSchema", {})} for n, e in sorted(exposed.items())],
                    "pending": pending, "missing": missing}}
            name = inp.get("tool")
            args = inp.get("arguments") or {}
            if not isinstance(name, str) or not name:
                return 400, {"error": "bad_input: tool is required"}
            if not isinstance(args, dict):
                return 400, {"error": "bad_input: arguments must be an object"}
            if name not in exposed:
                waiting = next((p for p in pending if p["name"] == name), None)
                if waiting is None:
                    return 404, {"error": "tool_unknown: %s offers no tool %s" % (self.fiche.name, name)}
                if waiting["change"] == "new":
                    return 403, {"error": "tool_not_reviewed: %s is new on the server, not exposed before a review"
                                 % name}
                return 403, {"error": "tool_changed: %s changed on the server (%s), not exposed before a review"
                             % (name, waiting["fingerprint"][:19])}
            cls = exposed[name]["class"]
            if cls != verb:
                return 403, {"error": "wrong_class: %s is a %s tool: call %s.%s" % (name, cls, self.fiche.name, cls)}
            result = s.call_tool(name, args)
            if result.get("isError"):
                return 422, {"error": "tool_error: %s" % (mc.text_of(result)[:300] or "the tool failed")}
            out = {"tool": name, "text": mc.text_of(result), "content": result.get("content") or []}
            if "structuredContent" in result:
                out["structuredContent"] = result["structuredContent"]
            return 200, {"output": out}
        except mc.McpError as e:
            return e.status, {"error": str(e)}
        finally:
            if s is not None:
                s.close()


def make_handler(cap, secret):
    class Handler(BaseHTTPRequestHandler):
        server_version = "mcp-client"

        def log_message(self, fmt, *args):  # the path only: never a body, never an account
            sys.stderr.write("%s %s\n" % (self.command, self.path.split("?")[0]))

        def answer(self, status, value):
            body = json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/healthz":
                return self.answer(200, {"ok": True, "capability": cap.fiche.name})
            self.answer(404, {"error": "not found"})

        def do_POST(self):
            size = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(min(size, 1 << 20))
            if not verify(secret, self.headers.get("Stroma-Signature"), body):
                return self.answer(401, {"error": "bad_signature"})
            if self.path == "/events":
                return self.answer(200, {})
            if not self.path.startswith("/actions/"):
                return self.answer(404, {"error": "not found"})
            try:
                call = json.loads(body)
            except ValueError:
                return self.answer(400, {"error": "bad_json"})
            if not isinstance(call, dict) or call.get("action") != self.path[len("/actions/"):]:
                return self.answer(400, {"error": "bad_call: the path and the action differ"})
            status, value = cap.handle(call)
            sys.stderr.write("call %s %s -> %d\n" % (call.get("call_id", "-"), call.get("action"), status))
            self.answer(status, value)

    return Handler


def main():
    fiche = mc.Fiche(os.environ["FICHE_DIR"])
    state = os.environ.get("STATE_DIR", "/data")
    os.makedirs(state, exist_ok=True)
    cap = Capability(fiche, url=os.environ.get("MCP_URL") or None, state_dir=state,
                     timeout=float(os.environ.get("MCP_TIMEOUT", "20")))
    port = int(os.environ.get("PORT", "8090"))
    sys.stderr.write("mcp-client %s: %d tools in its fiche, server %s, port %d\n"
                     % (fiche.name, len(fiche.tools), cap.url.split("?")[0], port))
    ThreadingHTTPServer(("0.0.0.0", port), make_handler(cap, signing_secret())).serve_forever()


if __name__ == "__main__":
    main()
