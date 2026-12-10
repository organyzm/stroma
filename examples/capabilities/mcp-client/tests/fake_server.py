# SPDX-License-Identifier: Apache-2.0
"""A fake MCP server (Streamable HTTP) for the tests: two tools, a bearer token, JSON or SSE answers, what it was called
with. Never a real service."""
import json
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TOKEN = "good-token"


def tools():
    return [
        {"name": "search", "description": "Search the pages of the wiki.",
         "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]},
         "annotations": {"readOnlyHint": True}},
        {"name": "create_page", "description": "Create a page in the wiki.",
         "inputSchema": {"type": "object", "properties": {"title": {"type": "string"}, "text": {"type": "string"}},
                         "required": ["title"]}},
    ]


class Fake:
    def __init__(self, sse=False):
        self.tools = tools()
        self.sse = sse
        self.calls = []
        self.sessions = set()
        fake = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def send(self, status, msg=None, sid=None):
                body = b""
                ctype = "application/json"
                if msg is not None:
                    if fake.sse:
                        ctype = "text/event-stream"
                        body = (": hello\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n"
                                "data: " + json.dumps(msg) + "\n\n").encode()
                    else:
                        body = json.dumps(msg).encode()
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                if sid:
                    self.send_header("Mcp-Session-Id", sid)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_DELETE(self):
                fake.sessions.discard(self.headers.get("Mcp-Session-Id"))
                self.send(200)

            def do_POST(self):
                if self.headers.get("Authorization") != "Bearer " + TOKEN:
                    return self.send(401)
                msg = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
                method = msg.get("method")
                if method == "initialize":
                    sid = uuid.uuid4().hex
                    fake.sessions.add(sid)
                    return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": {
                        "protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake", "version": "1"}}}, sid)
                if self.headers.get("Mcp-Session-Id") not in fake.sessions:
                    return self.send(404)
                if "id" not in msg:
                    return self.send(202)
                if method == "tools/list":
                    return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": {"tools": fake.tools}})
                if method == "tools/call":
                    p = msg.get("params") or {}
                    fake.calls.append((p.get("name"), p.get("arguments")))
                    if p.get("name") == "create_page" and not (p.get("arguments") or {}).get("title"):
                        return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": {
                            "isError": True, "content": [{"type": "text", "text": "a title is required"}]}})
                    return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": {
                        "content": [{"type": "text", "text": "%s done: %s" % (p.get("name"),
                                                                                json.dumps(p.get("arguments")))}]}})
                return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601,
                                                                                     "message": "no such method"}})

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = "http://127.0.0.1:%d/mcp" % self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def stop(self):
        self.httpd.shutdown()
        self.httpd.server_close()
