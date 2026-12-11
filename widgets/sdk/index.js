// SPDX-License-Identifier: Apache-2.0
// @matrix-stroma/widget-sdk: what a widget of Stroma needs inside a Matrix client (Element…).
//
//   const session = await connect({ api });            // the person's identity, checked by Stroma
//   const right = await access(session, { node, permission: "contribute" });
//   right.state  // "write" | "read" | "none": act, show read-only with "Request access", or show nothing
//   await session.call("mail.send", { node, to, subject });  // done | held (approval, confirmation) | refused
//
// The widget never decides: it signs in with the person's OpenID token (Stroma asks the person's own homeserver
// who it belongs to) and calls the API like any client; Stroma checks every call again (the model, the Gate,
// approvals, the device of the person when the rule asks for it). Secrets (accounts of capabilities) go through
// the API only, never through a Matrix message. No dependency, no build: an ES module served by Stroma at
// <api>/widgets/sdk/index.js.

/** Capabilities the widget asks its client for: none (the identity check needs none). */
export const CAPABILITIES = [];

/** Minimal Matrix widget API (MSC2762): capabilities, OpenID token, navigation. */
export class WidgetApi {
  /** @param {{widgetId: string, origin?: string, target?: any, source?: any}} opts */
  constructor({ widgetId, origin = "*", target = globalThis.parent, source = globalThis }) {
    this.widgetId = widgetId;
    this.origin = origin;
    this.target = target;
    this.source = source;
    this.pending = new Map();
    this.openidWaiters = new Map();
    this.counter = 0;
    this.ready = new Promise((resolve) => (this.markReady = resolve));
    this.onMessage = this.onMessage.bind(this);
  }

  start() {
    this.source.addEventListener("message", this.onMessage);
    return this;
  }

  stop() {
    this.source.removeEventListener("message", this.onMessage);
  }

  post(message) {
    this.target.postMessage(message, this.origin);
  }

  onMessage(event) {
    const data = event?.data;
    if (!data || typeof data !== "object" || data.widgetId !== this.widgetId) return;
    if (this.origin !== "*" && event.origin && event.origin !== this.origin) return;
    if (data.api === "fromWidget" && data.response !== undefined) {
      const resolve = this.pending.get(data.requestId);
      if (resolve) {
        this.pending.delete(data.requestId);
        resolve(data.response);
      }
      return;
    }
    if (data.api !== "toWidget" || data.response !== undefined) return;
    let response = {};
    switch (data.action) {
      case "capabilities":
        response = { capabilities: CAPABILITIES };
        break;
      case "notify_capabilities":
        this.markReady();
        break;
      case "openid_credentials": {
        const waiter = this.openidWaiters.get(data.data?.original_request_id);
        if (waiter) {
          this.openidWaiters.delete(data.data.original_request_id);
          waiter(data.data);
        }
        break;
      }
      default:
        break;
    }
    this.post({ ...data, response });
  }

  request(action, payload = {}) {
    const requestId = `stroma-${++this.counter}-${Date.now()}`;
    return new Promise((resolve) => {
      this.pending.set(requestId, resolve);
      this.post({ api: "fromWidget", widgetId: this.widgetId, requestId, action, data: payload });
    });
  }

  /** An OpenID token of the person using the client: {access_token, matrix_server_name, expires_in, token_type}. */
  async getOpenIDCredentials() {
    const requestId = `stroma-${++this.counter}-${Date.now()}`;
    const later = new Promise((resolve) => this.openidWaiters.set(requestId, resolve));
    const first = await new Promise((resolve) => {
      this.pending.set(requestId, resolve);
      this.post({ api: "fromWidget", widgetId: this.widgetId, requestId, action: "get_openid", data: {} });
    });
    if (first?.error) throw new Error(`the client answered: ${first.error.message || "error"}`);
    const answer = first?.state === "request" ? await later : first;
    if (answer?.state !== "allowed" || !answer.access_token) throw new Error("identity check refused in the client");
    return answer;
  }

  /** Former name of getOpenIDCredentials. */
  getOpenId() {
    return this.getOpenIDCredentials();
  }

  navigate(uri) {
    return this.request("org.matrix.msc2931.navigate", { uri });
  }
}

/** A value the client did not fill (`$matrix_user_id` left as is) counts as absent. */
function filled(v) {
  return v && !v.startsWith("$") ? v : null;
}

/**
 * Query parameters of a widget URL: those the client adds (widgetId, parentUrl) and fills ($matrix_user_id…),
 * and those Stroma adds when it puts the widget in a room (stroma_api, capability, node).
 */
export function widgetParams(search) {
  const q = new URLSearchParams(search);
  return {
    widgetId: filled(q.get("widgetId")),
    parentUrl: filled(q.get("parentUrl")),
    user: filled(q.get("user")),
    room: filled(q.get("room")),
    node: filled(q.get("node")),
    capability: filled(q.get("capability")),
    stromaApi: filled(q.get("stroma_api")),
  };
}

/** An answer of the API that is not a success: `code` is stable (`refused`, `denied`, `openid_mismatch`…). */
export class StromaError extends Error {
  constructor(message, { code, status, body } = {}) {
    super(message);
    this.name = "StromaError";
    this.code = code;
    this.status = status;
    this.body = body;
  }
}

/** A signed-in person, calling the API with their session. */
export class Session {
  /** @param {{api: string, token: string, userId: string, fetch?: typeof fetch}} opts */
  constructor({ api, token, userId, fetch: f = globalThis.fetch.bind(globalThis) }) {
    this.api = api.replace(/\/$/, "");
    this.token = token;
    this.userId = userId;
    this.fetch = f;
    this.catalog = null;
  }

  async request(method, path, body) {
    const res = await this.fetch(this.api + path, {
      method,
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${this.token}` },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const json = await res.json().catch(() => ({}));
    if (!res.ok) throw new StromaError(json.error || res.statusText || `HTTP ${res.status}`, { code: json.code, status: res.status, body: json });
    return json;
  }

  /**
   * Runs an action through the single write path. Resolves with `{status: "done", output, …}` or
   * `{status: "held", reason, call_id}` (waiting for an approval, or for the person's confirmation from their own
   * device); rejects with a StromaError when refused (`refused`: the model; `denied`: the Gate).
   */
  call(action, input) {
    return this.request("POST", `/actions/${encodeURIComponent(action)}`, input);
  }

  /** The dry run of an action: `{structure, impacts, gate?}`; nothing is written, a capability is never called. */
  preview(action, input) {
    return this.request("POST", `/preview/${encodeURIComponent(action)}`, input);
  }

  /** A space the person sees (`slug~key`, a former slug or the key); a StromaError 404 otherwise. */
  node(ref) {
    return this.request("GET", `/nodes/${encodeURIComponent(ref)}`);
  }

  /** Whether the person (or `user`) holds `permission` on `node`, and why: `{allowed, reason, path}`. */
  can(permission, node, user) {
    const q = new URLSearchParams({ permission, node });
    if (user) q.set("user", user);
    return this.request("GET", `/can?${q}`);
  }

  /** The catalog of actions (cached). */
  async actions() {
    if (!this.catalog) this.catalog = (await this.request("GET", "/actions")).actions ?? [];
    return this.catalog;
  }

  /** The permission an action asks on the space it names (its schema's target `node`), e.g. `contribute`. */
  async requires(action) {
    const a = (await this.actions()).find((x) => x.name === action);
    const targets = a?.input_schema?.["x-stroma"]?.targets ?? [];
    return (targets.find((t) => t.role === "node") ?? targets[0])?.permission ?? null;
  }

  /** What holds on a space for the capabilities: each instance, enabled or not, settings, account field names. */
  capabilitiesAt(node) {
    return this.request("GET", `/capabilities/at/${encodeURIComponent(node)}`);
  }

  /** The spaces the person sees where `capability` is enabled (a widget opened in a command center). */
  async where(capability) {
    return (await this.request("GET", `/capabilities/${encodeURIComponent(capability)}/where`)).spaces ?? [];
  }

  /** Asks the people who give roles on `node` for `permission`; Stroma tells them, grants nothing by itself. */
  requestAccess(node, permission, reason) {
    const input = { node };
    if (permission) input.permission = permission;
    if (reason) input.reason = reason;
    return this.call("access.request", input);
  }
}

/**
 * Exchanges an OpenID token for a session. `user`: who the client says is using it (`$matrix_user_id`): a token
 * of another account is refused by Stroma (`openid_mismatch`).
 */
export async function signIn({ api, openid, user, fetch: f = globalThis.fetch.bind(globalThis) }) {
  const body = {
    access_token: openid.access_token,
    matrix_server_name: openid.matrix_server_name,
    token_type: openid.token_type ?? "Bearer",
    expires_in: openid.expires_in,
  };
  if (user) body.user_id = user;
  const res = await f(api.replace(/\/$/, "") + "/login/openid", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) throw new StromaError(json.error || `sign-in refused (${res.status})`, { code: json.code, status: res.status, body: json });
  if (user && json.user_id !== user) throw new StromaError(`signed in as ${json.user_id}, not ${user}`, { code: "openid_mismatch", status: 401 });
  return new Session({ api, token: json.token, userId: json.user_id, fetch: f });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * Inside a Matrix client: agrees capabilities with the client, asks it for the person's OpenID token (once more
 * after a refusal: Element asks the person the first time) and signs in to Stroma at `api`.
 * Resolves with a Session (`session.widget`: the WidgetApi).
 */
export async function connect({ api, params = widgetParams(globalThis.location?.search ?? ""), readyMs = 15000, fetch: f } = {}) {
  if (!api) throw new Error("connect: the API URL of Stroma is required");
  if (globalThis.parent === globalThis || !params.widgetId) throw new Error("open this widget in a Matrix client");
  const origin = params.parentUrl ? new URL(params.parentUrl).origin : "*";
  const widget = new WidgetApi({ widgetId: params.widgetId, origin }).start();
  // The client answers requests only once capabilities are agreed (notify_capabilities).
  await Promise.race([widget.ready, sleep(readyMs)]);
  let openid;
  try {
    openid = await widget.getOpenIDCredentials();
  } catch {
    await sleep(2000);
    openid = await widget.getOpenIDCredentials();
  }
  const session = await signIn({ api, openid, user: params.user, ...(f ? { fetch: f } : {}) });
  session.widget = widget;
  return session;
}

/**
 * What the person may do on a space, for a widget to show:
 * - `write`: they hold `permission` there (the form is active; Stroma still checks every call);
 * - `read`: they see the space but do not hold it (read-only, with "Request access");
 * - `none`: they do not see the space (show nothing of it).
 * `permission` defaults to what `action` requires, else `contribute`.
 */
export async function access(session, { node, permission, action } = {}) {
  if (!node) return { state: "none", reason: "no space" };
  let space;
  try {
    space = await session.node(node);
  } catch (e) {
    if (e.status === 404) return { state: "none", reason: "you do not see this space" };
    throw e;
  }
  const p = permission ?? (action ? await session.requires(action) : null) ?? "contribute";
  const can = await session.can(p, space.key ?? node);
  return { state: can.allowed ? "write" : "read", permission: p, reason: can.reason, node: space };
}
