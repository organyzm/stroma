#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""send-email: a Stroma capability in plain Python (standard library only).

Stroma calls POST /actions/mail.send with a JSON body (call_id, node, actor, input, settings, account) and the header
Stroma-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>." + body> made with the secret shared with Stroma.
This server:
  - refuses a request whose signature is missing, wrong or older than 5 minutes (401);
  - sends the e-mail with the space's account (account.smtp_url), from settings.from;
  - never sends the same call twice: the call ID is the idempotency key (kept in STATE_DIR/done.jsonl), a replay
    answers the first result;
  - never logs the account.
Also POST /events (changes of the graph Stroma relays, if the manifest subscribes), GET /healthz and the widget,
GET /widget/ (widget/: index.html, app.js, style.css), served only when STROMA_API_URL names the one Stroma it talks to.

Environment: STROMA_SIGNING_SECRET or STROMA_SIGNING_SECRET_FILE, PORT (8090), STATE_DIR (/data),
STROMA_API_URL (e.g. https://stroma.acme.example/_stroma/v0: where browsers reach Stroma's API, for the widget).
"""
import hashlib
import hmac
import json
import os
import smtplib
import sys
import threading
import time
from email.message import EmailMessage
from email.utils import make_msgid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from html import escape
from urllib.parse import unquote, urlsplit

TOLERANCE = 300
WIDGET_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "widget")
WIDGET_FILES = {"index.html": "text/html; charset=utf-8", "app.js": "text/javascript; charset=utf-8",
                "style.css": "text/css; charset=utf-8"}
STROMA_API = os.environ.get("STROMA_API_URL", "").rstrip("/")


def signing_secret():
    if os.environ.get("STROMA_SIGNING_SECRET"):
        return os.environ["STROMA_SIGNING_SECRET"].encode()
    with open(os.environ["STROMA_SIGNING_SECRET_FILE"], encoding="utf-8") as fh:
        return fh.read().strip().encode()


SECRET = signing_secret()
STATE = os.environ.get("STATE_DIR", "/data")
DONE_FILE = os.path.join(STATE, "done.jsonl")
lock = threading.Lock()
done = {}


def load_done():
    try:
        with open(DONE_FILE, encoding="utf-8") as fh:
            for line in fh:
                if line.strip():
                    entry = json.loads(line)
                    done[entry["call_id"]] = entry["output"]
    except FileNotFoundError:
        pass


def verify(header, body):
    """None when the signature is good, else why not."""
    if not header:
        return "no signature"
    parts = dict(p.strip().split("=", 1) for p in header.split(",") if "=" in p)
    try:
        ts = int(parts.get("t", ""))
    except ValueError:
        return "malformed signature"
    if abs(time.time() - ts) > TOLERANCE:
        return "signature too old"
    expected = hmac.new(SECRET, ("%d." % ts).encode() + body, hashlib.sha256).hexdigest()
    if not hmac.compare_digest(expected, parts.get("v1", "")):
        return "signature does not match"
    return None


def send_mail(call):
    account = call.get("account") or {}
    settings = call.get("settings") or {}
    inp = call["input"]
    url = urlsplit(account["smtp_url"])
    host, port = url.hostname, url.port or (465 if url.scheme == "smtps" else 25)
    msg = EmailMessage()
    msg["From"] = settings.get("from") or "stroma@%s" % host
    msg["To"] = inp["to"]
    msg["Subject"] = inp["subject"]
    msg["Message-ID"] = make_msgid(domain="stroma.invalid")
    msg["X-Stroma-Call-Id"] = call["call_id"]
    msg["X-Stroma-Asked-By"] = call["actor"]["user"]
    msg.set_content(inp.get("text") or "")
    smtp = smtplib.SMTP_SSL if url.scheme == "smtps" else smtplib.SMTP
    with smtp(host, port, timeout=20) as s:
        if url.username:
            s.login(unquote(url.username), unquote(url.password or ""))
        s.send_message(msg)
    return {"sent": True, "to": inp["to"], "message_id": msg["Message-ID"]}


class Handler(BaseHTTPRequestHandler):
    server_version = "send-email/1"

    def log_message(self, fmt, *args):  # one line per request, never a body
        sys.stderr.write("%s %s\n" % (self.command, self.path))

    def answer(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/healthz":
            return self.answer(200, {"ok": True, "done": len(done)})
        path = self.path.split("?", 1)[0]
        if path.startswith("/widget/"):
            return self.widget(path[len("/widget/"):] or "index.html")
        return self.answer(404, {"error": "not found"})

    def widget(self, name):
        """The widget's files. The page talks to STROMA_API_URL only (its CSP says so); without it, no widget."""
        if not STROMA_API or name not in WIDGET_FILES:
            return self.answer(404, {"error": "not found"})
        with open(os.path.join(WIDGET_DIR, name), "rb") as fh:
            data = fh.read()
        if name == "index.html":
            data = data.replace(b"__STROMA_API__", escape(STROMA_API, quote=True).encode())
        parts = urlsplit(STROMA_API)
        stroma = "%s://%s" % (parts.scheme, parts.netloc)
        self.send_response(200)
        self.send_header("Content-Type", WIDGET_FILES[name])
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Content-Security-Policy", "default-src 'none'; script-src 'self' %s; style-src 'self'; "
                         "connect-src %s; img-src 'self' data:; base-uri 'none'; form-action 'none'" % (stroma, stroma))
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        why = verify(self.headers.get("Stroma-Signature"), body)
        if why:
            return self.answer(401, {"error": why})
        try:
            call = json.loads(body)
        except ValueError:
            return self.answer(400, {"error": "not JSON"})
        if self.path == "/events":
            with open(os.path.join(STATE, "events.jsonl"), "a", encoding="utf-8") as fh:
                fh.write(json.dumps({"seq": call.get("seq"), "type": call.get("change", {}).get("event", {}).get("type")}) + "\n")
            return self.answer(200, {"ok": True})
        if self.path != "/actions/mail.send":
            return self.answer(404, {"error": "unknown action"})
        call_id = call.get("call_id")
        if not call_id or call_id != self.headers.get("Stroma-Call-Id"):
            return self.answer(400, {"error": "call_id missing or different from Stroma-Call-Id"})
        with lock:  # one send at a time: a replay waits for the first and answers its result
            if call_id in done:
                return self.answer(200, {"output": done[call_id], "replayed": True})
            try:
                output = send_mail(call)
            except (KeyError, TypeError) as err:
                return self.answer(400, {"error": "missing %s" % err})
            except (OSError, smtplib.SMTPException) as err:
                return self.answer(502, {"error": "SMTP: %s" % type(err).__name__})
            done[call_id] = output
            with open(DONE_FILE, "a", encoding="utf-8") as fh:
                fh.write(json.dumps({"call_id": call_id, "output": output}) + "\n")
        return self.answer(200, {"output": output})


def main():
    os.makedirs(STATE, exist_ok=True)
    load_done()
    port = int(os.environ.get("PORT", "8090"))
    sys.stderr.write("send-email listening on :%d\n" % port)
    ThreadingHTTPServer(("0.0.0.0", port), Handler).serve_forever()


if __name__ == "__main__":
    main()
