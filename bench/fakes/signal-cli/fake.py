#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""A fake signal-cli for the CHANNELS series (K17): signal-cli's JSON-RPC over TCP (port 7583, what Stroma's Signal
adapter talks), edits judged as Signal-iOS applies them: every send gets a new timestamp; an edit must name the
timestamp of the LATEST revision of its message (iOS shows a message under its last edit's timestamp and keeps the
original's on a copy of the past revision): an edit naming an older one is refused. Control port 7584 (bench network
only), reached by the series through docker compose exec: "python3 fake.py ctl GET /ops?since=N",
"python3 fake.py ctl POST /inject '{"source": ..., "name": ..., "text": ...}'", "python3 fake.py ctl GET /messages".
"""
import json
import socketserver
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOCK = threading.Lock()
OPS = []            # every call: {seq, method, params, result | error}
MESSAGES = {}       # original timestamp -> {latest, text, revisions: [ts...], to}
CLIENTS = []        # connected JSON-RPC sockets
CLOCK = [int(time.time() * 1000)]


def now():
    CLOCK[0] = max(CLOCK[0] + 1, int(time.time() * 1000))
    return CLOCK[0]


def handle(req):
    method, p = req.get("method"), req.get("params") or {}
    result, error = {}, None
    if method == "send":
        ts = now()
        edit = p.get("editTimestamp")
        if edit is not None:
            orig = next((o for o, m in MESSAGES.items() if m["latest"] == edit), None)
            if orig is None:
                error = "edit of %s refused: not the latest revision of a message (as Signal-iOS)" % edit
            else:
                m = MESSAGES[orig]
                m.update(latest=ts, text=p.get("message", ""))
                m["revisions"].append(ts)
                result = {"timestamp": ts}
        else:
            MESSAGES[ts] = {"latest": ts, "text": p.get("message", ""), "revisions": [ts],
                            "to": p.get("recipient") or p.get("groupId")}
            result = {"timestamp": ts}
    elif method == "listGroups":
        result = []
    elif method == "updateGroup":
        result = {"groupId": "G%d" % now()}
    out = {"jsonrpc": "2.0", "id": req.get("id")}
    if error:
        out["error"] = {"code": -1, "message": error}
    else:
        out["result"] = result
    OPS.append({"seq": len(OPS) + 1, "method": method, "params": p,
                **({"error": error} if error else {"result": result})})
    return out


class Rpc(socketserver.StreamRequestHandler):
    def handle(self):
        with LOCK:
            CLIENTS.append(self.wfile)
        try:
            for line in self.rfile:
                try:
                    req = json.loads(line)
                except ValueError:
                    continue
                with LOCK:
                    ans = handle(req)
                    self.wfile.write((json.dumps(ans) + "\n").encode())
                    self.wfile.flush()
        finally:
            with LOCK:
                if self.wfile in CLIENTS:
                    CLIENTS.remove(self.wfile)


class Ctl(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        with LOCK:
            if self.path.startswith("/ops"):
                since = int((self.path.split("since=") + ["0"])[1] or 0)
                return self.reply(200, {"ops": [o for o in OPS if o["seq"] > since], "clients": len(CLIENTS)})
            if self.path.startswith("/messages"):
                return self.reply(200, {"messages": {str(k): v for k, v in MESSAGES.items()}})
        self.reply(404, {})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or b"{}")
        if self.path == "/inject":
            ts = body.get("ts") or now()
            dm = {"timestamp": ts, "message": body.get("text", "")}
            note = {"jsonrpc": "2.0", "method": "receive", "params": {"account": "+15550000001", "envelope": {
                "sourceUuid": body["source"], "sourceName": body.get("name", ""), "timestamp": ts, "dataMessage": dm}}}
            with LOCK:
                sent = 0
                for w in list(CLIENTS):
                    try:
                        w.write((json.dumps(note) + "\n").encode())
                        w.flush()
                        sent += 1
                    except OSError:
                        pass
            return self.reply(200 if sent else 503, {"ts": ts, "clients": sent})
        self.reply(404, {})


def ctl(method, path, body=None):
    req = urllib.request.Request("http://127.0.0.1:7584" + path, method=method,
                                 data=None if body is None else body.encode(),
                                 headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            print(r.read().decode())
    except urllib.error.HTTPError as e:
        print(e.read().decode())


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "ctl":
        ctl(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else None)
        sys.exit(0)
    socketserver.ThreadingTCPServer.allow_reuse_address = True
    socketserver.ThreadingTCPServer.daemon_threads = True
    rpc = socketserver.ThreadingTCPServer(("0.0.0.0", 7583), Rpc)
    threading.Thread(target=rpc.serve_forever, daemon=True).start()
    print("fake signal-cli: JSON-RPC 7583, control 7584", flush=True)
    ThreadingHTTPServer(("0.0.0.0", 7584), Ctl).serve_forever()
