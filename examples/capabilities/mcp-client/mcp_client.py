# SPDX-License-Identifier: Apache-2.0
"""The tools of a remote MCP server as a Stroma capability: the client side (Python standard library only).

Stroma's MCP server (docs/mcp.md) lets an agent call Stroma; this is the other way round: a capability calls the tools
of another service's MCP server (Streamable HTTP, protocol 2025-06-18), for the person who asked, with her account.

A **fiche** is a folder with the capability's manifest (capability.toml) and mcp.toml:

    url = "https://mcp.example.com/mcp"     # the server (an operator may point it elsewhere: MCP_URL, e.g. a bench)
    token_field = "access_token"            # the account field sent as the bearer token (OAuth: access_token)

    [[tools]]                               # the frozen list: what the developer reviewed, by hand
    name = "search"
    class = "read"                          # read: <name>.read, never an approval; write: <name>.write
    fingerprint = "sha256:..."              # of the tool as reviewed (fingerprint() below); "" = classed, not pinned

A tool is **exposed** only when the server's tool has the fingerprint the fiche pinned, or the one an administrator of
the installation accepted afterwards (settings.reviewed.<tool> = {fingerprint, class}, set with capability.enable; the
class read only for a tool the fiche classes read). A new tool, a tool whose description, schema or annotations
changed, a tool the fiche names without a fingerprint: **pending**, listed with what changed, never called.
"""
import hashlib
import json
import tomllib
import urllib.error
import urllib.request
from urllib.parse import urlsplit

PROTOCOL = "2025-06-18"
CLIENT = {"name": "stroma-mcp-client", "version": "1"}
CLASSES = ("read", "write")
# what the fingerprint covers: everything the model calling the tool reads, and what says how it behaves
FINGERPRINTED = ("name", "title", "description", "inputSchema", "outputSchema", "annotations")
MAX_ANSWER = 8 << 20


class McpError(Exception):
    """A failure with a stable code (the capability answers "<code>: <message>")."""

    def __init__(self, code, message, status=422):
        super().__init__("%s: %s" % (code, message))
        self.code, self.message, self.status = code, message, status


def fingerprint(tool):
    """sha256 of the tool's canonical JSON (sorted keys, no spaces) over FINGERPRINTED."""
    keep = {k: tool[k] for k in FINGERPRINTED if k in tool and tool[k] is not None}
    text = json.dumps(keep, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(text.encode("utf-8")).hexdigest()


class Fiche:
    """capability.toml (its name, actions, account) and mcp.toml (server, token field, frozen tools) of one folder."""

    def __init__(self, folder):
        with open(folder.rstrip("/") + "/capability.toml", "rb") as fh:
            manifest = tomllib.load(fh)
        with open(folder.rstrip("/") + "/mcp.toml", "rb") as fh:
            conf = tomllib.load(fh)
        self.name = manifest["name"]
        self.actions = set((manifest.get("actions") or {}).keys())
        self.account = manifest.get("account", "none")
        self.url = conf["url"]
        self.token_field = conf.get("token_field", "access_token")
        self.tools = {}
        for t in conf.get("tools") or []:
            if t.get("class") not in CLASSES:
                raise ValueError("mcp.toml: tool %r: class must be read or write" % t.get("name"))
            fp = t.get("fingerprint", "")
            if fp and not fp.startswith("sha256:"):
                raise ValueError("mcp.toml: tool %r: fingerprint must start with sha256:" % t["name"])
            if t["name"] in self.tools:
                raise ValueError("mcp.toml: tool %r listed twice" % t["name"])
            self.tools[t["name"]] = {"class": t["class"], "fingerprint": fp}
        if self.account not in ("user", "space"):
            raise ValueError('capability.toml: an MCP client acts with an account: account = "user" or "space"')
        missing = {"read", "write", "tools"} - self.actions
        if missing:
            raise ValueError("capability.toml: actions %s missing" % sorted(missing))
        if urlsplit(self.url).scheme not in ("https", "http"):
            raise ValueError("mcp.toml: url must be http(s)")


def review(fiche, live, settings=None):
    """What is exposed and what waits for a review, from the server's tools (live, as tools/list answers them) and
    the installation's settings. Returns (exposed {name: {class, fingerprint, source, tool}}, pending [...],
    missing [names of the fiche the server no longer offers])."""
    reviewed = (settings or {}).get("reviewed") if isinstance(settings, dict) else None
    reviewed = reviewed if isinstance(reviewed, dict) else {}
    exposed, pending, seen = {}, [], set()
    for tool in live:
        name = tool.get("name")
        if not isinstance(name, str) or not name or name in seen:
            continue
        seen.add(name)
        fp = fingerprint(tool)
        pinned = fiche.tools.get(name)
        accepted = reviewed.get(name) if isinstance(reviewed.get(name), dict) else None
        if pinned and pinned["fingerprint"] == fp:
            exposed[name] = {"class": pinned["class"], "fingerprint": fp, "source": "fiche", "tool": tool}
        elif accepted and accepted.get("fingerprint") == fp:
            # an administrator's review exposes for reading only what the developer classed read
            cls = "read" if accepted.get("class") == "read" and pinned and pinned["class"] == "read" else "write"
            exposed[name] = {"class": cls, "fingerprint": fp, "source": "review", "tool": tool}
        else:
            change = "new" if not pinned else ("modified" if pinned["fingerprint"] else "unpinned")
            pending.append({"name": name, "change": change, "fingerprint": fp,
                            "pinned": (pinned or {}).get("fingerprint", ""),
                            "class": pinned["class"] if pinned else "write",
                            "description": tool.get("description", ""), "inputSchema": tool.get("inputSchema", {}),
                            "annotations": tool.get("annotations", {})})
    missing = sorted(n for n in fiche.tools if n not in seen)
    return exposed, pending, missing


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """No redirection followed: the server is the fiche's, never another one it would send the account to."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(req.full_url, code, "redirection refused", headers, fp)


class Session:
    """One MCP session over Streamable HTTP: initialize, then tools/list and tools/call; JSON or SSE answers."""

    def __init__(self, url, token, timeout=20, opener=None):
        self.url, self.token, self.timeout = url, token, timeout
        self.session_id = None
        self.next_id = 0
        self.opener = opener or urllib.request.build_opener(NoRedirect)

    def _headers(self):
        h = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream",
             "User-Agent": "stroma-mcp-client/1"}
        if self.token:
            h["Authorization"] = "Bearer " + self.token
        if self.session_id:
            h["Mcp-Session-Id"] = self.session_id
            h["MCP-Protocol-Version"] = PROTOCOL
        return h

    def _post(self, message, expect_answer=True):
        req = urllib.request.Request(self.url, data=json.dumps(message).encode(), headers=self._headers(),
                                     method="POST")
        try:
            resp = self.opener.open(req, timeout=self.timeout)
        except urllib.error.HTTPError as e:
            if e.code in (401, 403):
                raise McpError("account_refused", "the MCP server refused the account (HTTP %d): connect it again"
                               % e.code, 403) from None
            raise McpError("mcp_failed", "the MCP server answered HTTP %d" % e.code, 424) from None
        except (urllib.error.URLError, OSError) as e:
            raise McpError("mcp_unreachable", "the MCP server did not answer (%s)" % type(e).__name__, 424) from None
        with resp:
            sid = resp.headers.get("Mcp-Session-Id")
            if sid:
                self.session_id = sid
            if not expect_answer:
                return None
            kind = (resp.headers.get("Content-Type") or "").split(";")[0].strip().lower()
            if kind == "text/event-stream":
                return self._from_stream(resp, message.get("id"))
            body = resp.read(MAX_ANSWER + 1)
        if len(body) > MAX_ANSWER:
            raise McpError("mcp_failed", "the MCP server's answer is too long", 424)
        try:
            data = json.loads(body or b"null")
        except ValueError:
            raise McpError("mcp_failed", "the MCP server's answer is not JSON", 424) from None
        if isinstance(data, list):
            data = next((d for d in data if isinstance(d, dict) and d.get("id") == message.get("id")), None)
        return self._result(data)

    def _from_stream(self, resp, want):
        data_lines, read = [], 0
        for raw in resp:
            read += len(raw)
            if read > MAX_ANSWER:
                raise McpError("mcp_failed", "the MCP server's answer is too long", 424)
            line = raw.decode("utf-8", "replace").rstrip("\r\n")
            if line.startswith("data:"):
                data_lines.append(line[5:].lstrip(" "))
                continue
            if line == "" and data_lines:
                msg = _json(data_lines)
                data_lines = []
                if isinstance(msg, dict) and msg.get("id") == want and ("result" in msg or "error" in msg):
                    return self._result(msg)
        msg = _json(data_lines) if data_lines else None
        if isinstance(msg, dict) and msg.get("id") == want:
            return self._result(msg)
        raise McpError("mcp_failed", "the MCP server's stream ended without an answer", 424)

    @staticmethod
    def _result(msg):
        if not isinstance(msg, dict):
            raise McpError("mcp_failed", "the MCP server gave no answer", 424)
        if "error" in msg:
            err = msg.get("error") or {}
            raise McpError("mcp_error", "%s (%s)" % (str(err.get("message", ""))[:200], err.get("code")))
        return msg.get("result") or {}

    def request(self, method, params=None):
        self.next_id += 1
        return self._post({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params or {}})

    def initialize(self):
        result = self.request("initialize", {"protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": CLIENT})
        self._post({"jsonrpc": "2.0", "method": "notifications/initialized"}, expect_answer=False)
        return result

    def list_tools(self):
        tools, cursor = [], None
        for _ in range(50):
            result = self.request("tools/list", {"cursor": cursor} if cursor else {})
            tools.extend(t for t in result.get("tools") or [] if isinstance(t, dict))
            cursor = result.get("nextCursor")
            if not cursor:
                return tools
        raise McpError("mcp_failed", "tools/list never ends", 424)

    def call_tool(self, name, arguments):
        return self.request("tools/call", {"name": name, "arguments": arguments or {}})

    def close(self):
        if not self.session_id:
            return
        req = urllib.request.Request(self.url, method="DELETE", headers=self._headers())
        try:
            self.opener.open(req, timeout=5).close()
        except Exception:  # noqa: BLE001 - ending a session is a courtesy
            pass


def _json(lines):
    try:
        return json.loads("\n".join(lines))
    except ValueError:
        return None


def text_of(result):
    """The text parts of a tools/call result, joined (what a person reads)."""
    return "\n".join(str(p.get("text", "")) for p in result.get("content") or []
                     if isinstance(p, dict) and p.get("type") == "text")
