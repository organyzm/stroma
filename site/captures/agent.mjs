// SPDX-License-Identifier: AGPL-3.0-or-later
// Claude, an agent with its own Matrix account on the bench, talking to Stroma's MCP server as a remote MCP client
// would (no model behind it: the calls are scripted). It signs in by the token exchange of its Matrix OpenID token
// (docs/mcp.md, "agents without a browser").
import { signIn } from "./scenario.mjs";

const TE = "urn:ietf:params:oauth:grant-type:token-exchange";
const OPENID = "urn:stroma:params:oauth:token-type:matrix-openid";

export class Agent {
  constructor(env) { this.env = env; this.url = env.api + "/_stroma/mcp"; this.n = 0; }

  /** Declares the account an agent (agent.register, called by the account itself): before anyone delegates to it. */
  async register() {
    const s = await signIn(this.env, "claude");
    try {
      await s.call("agent.register", { note: "Claude, Tom's assistant (site screenshots)" }).catch((e) => {
        // Registered by an earlier run: an agent may not register (again).
        if (!/already|conflict|never delegates nor registers/i.test(String(e?.message || e))) throw e;
      });
    } finally {
      await s.close();
    }
    return this;
  }

  /** Signs in to the MCP server: the token exchange of the agent's Matrix OpenID token, then initialize. */
  async start() {
    {
      // The Matrix OpenID token of the agent's own account, as any Matrix client asks it.
      const mx = await fetch(this.env.homeserver + "/_matrix/client/v3/login", { method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ type: "m.login.password", identifier: { type: "m.id.user", user: "claude" },
                               password: this.env.secrets.claude, initial_device_display_name: "Claude (MCP)" }) })
        .then((r) => r.json());
      const openid = await fetch(this.env.homeserver + "/_matrix/client/v3/user/" + encodeURIComponent(mx.user_id)
        + "/openid/request_token", { method: "POST", headers: { Authorization: "Bearer " + mx.access_token,
        "Content-Type": "application/json" }, body: "{}" }).then((r) => r.json());
      await fetch(this.env.homeserver + "/_matrix/client/v3/logout", { method: "POST",
        headers: { Authorization: "Bearer " + mx.access_token } });
      const tok = await fetch(this.env.api + "/_stroma/oauth/token", { method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded" },
        body: new URLSearchParams({ grant_type: TE, subject_token_type: OPENID, subject_token: openid.access_token,
          matrix_server_name: openid.matrix_server_name, resource: this.url }) }).then((r) => r.json());
      if (!tok.access_token) throw new Error("token exchange refused: " + JSON.stringify(tok));
      this.token = tok.access_token;
    }
    const init = await this.rpc("initialize", { protocolVersion: "2025-11-25", capabilities: {},
                                                clientInfo: { name: "stroma-site-captures", version: "1" } });
    this.version = init?.result?.protocolVersion;
    await this.post({ jsonrpc: "2.0", method: "notifications/initialized" });
    return this;
  }

  headers() {
    const h = { Authorization: "Bearer " + this.token, Accept: "application/json, text/event-stream",
                "Content-Type": "application/json" };
    if (this.sid) h["Mcp-Session-Id"] = this.sid;
    if (this.version) h["MCP-Protocol-Version"] = this.version;
    return h;
  }

  async post(body) {
    const r = await fetch(this.url, { method: "POST", headers: this.headers(), body: JSON.stringify(body) });
    if (r.headers.get("mcp-session-id")) this.sid = r.headers.get("mcp-session-id");
    const text = await r.text();
    if (!text) return null;
    if ((r.headers.get("content-type") || "").includes("text/event-stream")) {
      const data = text.split("\n").filter((l) => l.startsWith("data:")).map((l) => l.slice(5).trim()).pop();
      return data ? JSON.parse(data) : null;
    }
    return JSON.parse(text);
  }

  rpc(method, params = {}) { return this.post({ jsonrpc: "2.0", id: ++this.n, method, params }); }

  async tools() { return ((await this.rpc("tools/list"))?.result?.tools || []).map((t) => t.name); }

  async call(name, args) {
    const v = await this.rpc("tools/call", { name, arguments: args });
    return { out: v?.result?.structuredContent || null, error: Boolean(v?.result?.isError), raw: v };
  }
}
