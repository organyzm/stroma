// SPDX-License-Identifier: Apache-2.0
// A signed-in person's client of Stroma's API. Built on @matrix-stroma/widget-sdk's Session (same HTTP client, same error
// codes): a script, a server or a front end gets typed calls of every action and of every read of /_stroma/v1.

import { Session, StromaError, signIn as widgetSignIn } from "@matrix-stroma/widget-sdk";
import type { OpenIDCredentials, Space } from "@matrix-stroma/widget-sdk";
import { API_PREFIX, OPERATIONS as OPS } from "./generated.ts";
import type {
  Accounts, Action, ActionInputs, ApprovalDetail, CallDetail, CallDone, CallHeld, CallsPage, Can, CanResults, Delegations,
  Manifest, CapabilitiesAt, CapabilityWhere, Connect, HeldCall, KindSet, Node, Operations, Preview,
  SearchHit, SearchPage, TreeEntry, TreePage, Version, Whoami,
} from "./generated.ts";
import type { DeviceChannel } from "./device.ts";

export { StromaError };
export type { OpenIDCredentials };

/** The name of an action: a built-in one (typed), or any other (a capability's) as a string. */
export type ActionName = keyof ActionInputs | (string & {});
/** The input of `A`: typed for the actions `ActionInputs` knows. */
export type InputOf<A extends string> = A extends keyof ActionInputs ? ActionInputs[A] : Record<string, unknown>;
/** A call's answer: done, or held (waiting for an approval or the person's own device). */
export type CallResult = CallDone | CallHeld;

type FetchLike = typeof fetch;

export interface ClientOptions {
  /** The API, e.g. `https://stroma.acme.example/_stroma/v1` (a bare origin gets `/_stroma/v1`). */
  api: string;
  token: string;
  userId: string;
  fetch?: FetchLike;
  /** Signs in again when the session is gone (Stroma restarted, expired): returns a new session token. */
  renew?: () => Promise<{ token: string; userId: string }>;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** The API's base URL: `api` as given, or an origin completed with `/_stroma/v1`. */
export function apiUrl(api: string): string {
  const trimmed = api.replace(/\/+$/, "");
  return /\/_stroma\/v\d+$/.test(trimmed) ? trimmed : trimmed + API_PREFIX;
}

function enc(s: string): string {
  return encodeURIComponent(s);
}

function query(params: Record<string, unknown>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== null && v !== "") q.set(k, String(v));
  const s = q.toString();
  return s ? "?" + s : "";
}

/** A space reference: its `slug~key`, a former slug, the key alone, or a node as answered by the API. */
export type SpaceRef = string | { id: string };

function ref(n: SpaceRef): string {
  return typeof n === "string" ? n : n.id;
}

export class Stroma extends Session {
  declare api: string;
  declare token: string;
  declare userId: string;
  renew?: () => Promise<{ token: string; userId: string }>;
  device?: DeviceChannel;

  constructor(opts: ClientOptions) {
    super({ api: apiUrl(opts.api), token: opts.token, userId: opts.userId, fetch: opts.fetch });
    this.renew = opts.renew;
  }

  /** A client for a session made by @matrix-stroma/widget-sdk (`signIn`, `connect`). */
  static from(session: Session, opts: { renew?: ClientOptions["renew"]; fetch?: FetchLike } = {}): Stroma {
    const s = session as Session & { token: string; fetch: FetchLike };
    return new Stroma({ api: s.api, token: s.token, userId: s.userId, fetch: opts.fetch ?? s.fetch, renew: opts.renew });
  }

  /** Sends the requests that need the person's own device (approvals, the model's `device:` actions) through it. */
  withDevice(device: DeviceChannel): this {
    this.device = device;
    return this;
  }

  override async request<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
    try {
      return await super.request<T>(method, path, body);
    } catch (e) {
      if (!(e instanceof StromaError) || e.status !== 401 || e.code !== "unauthorized" || !this.renew) throw e;
      const s = await this.renew();
      this.token = s.token;
      this.userId = s.userId;
      return super.request<T>(method, path, body);
    }
  }

  /** Any operation of the API by its operationId, typed from the OpenAPI document. */
  op<O extends keyof Operations>(id: O, params: Operations[O]["params"], body?: Operations[O]["body"]): Promise<Operations[O]["response"]> {
    return this.request(...operationRequest(id, params as Record<string, unknown>, body));
  }

  version(): Promise<Version> {
    return this.request("GET", "/version");
  }

  whoami(): Promise<Whoami> {
    return this.request("GET", "/whoami");
  }

  kinds(): Promise<KindSet> {
    return this.request("GET", "/kinds");
  }

  override actions(): Promise<Action[]> {
    return super.actions() as Promise<Action[]>;
  }

  action(name: string): Promise<Action> {
    return this.request("GET", `/actions/${enc(name)}`);
  }

  /**
   * Any action of the catalog, built-in or a capability's, through the single write path: `{status: "done"}` or
   * `{status: "held"}`; a StromaError (`refused`, `denied`, `invalid_input`…) otherwise. `via: "device"` sends it
   * from the person's own device (`withDevice`), for what the model keeps for devices.
   */
  override call<A extends ActionName>(action: A, input: InputOf<A & string>, opts: { via?: "api" | "device" } = {}): Promise<CallResult> {
    if (opts.via === "device") {
      if (!this.device) return Promise.reject(new StromaError("no device: give one with withDevice()", { code: "needs_device" }));
      return this.device.request(action, input as Record<string, unknown>);
    }
    return super.call(action, input as object) as Promise<CallResult>;
  }

  override preview<A extends ActionName>(action: A, input: InputOf<A & string>): Promise<Preview> {
    return super.preview(action, input as object) as Promise<Preview>;
  }

  override node(r: SpaceRef): Promise<Node & Space> {
    return super.node(ref(r)) as unknown as Promise<Node & Space>;
  }

  override can(permission: string, node: SpaceRef, user?: string): Promise<Can> {
    return super.can(permission, ref(node), user) as Promise<Can>;
  }

  /**
   * Several checks for the signed-in person in one request (`POST /can`, at most 100): the answers in the same order
   * (`allowed: false, code: "not_found"` for a space unknown or hidden). For someone else, `can(…, user)`.
   */
  canMany(checks: Array<{ permission: string; node: SpaceRef }>): Promise<CanResults> {
    return this.request("POST", "/can", { checks: checks.map((c) => ({ permission: c.permission, node: ref(c.node) })) });
  }

  /** One call of the person's journal (`held`: its approval when it waited). */
  getCall(callId: string): Promise<CallDetail> {
    return this.request("GET", `/calls/${enc(callId)}`);
  }

  /**
   * Waits until a held call has run (approved, or confirmed from the person's device) or ended: resolves with the
   * journaled call; a StromaError `timeout` after `timeoutMs`.
   */
  async wait(callId: string, { timeoutMs = 120_000, intervalMs = 2_000 } = {}): Promise<CallDetail> {
    const end = Date.now() + timeoutMs;
    for (;;) {
      const c = await this.getCall(callId);
      if (c.status !== "held") return c;
      if (Date.now() >= end) throw new StromaError(`call ${callId} still held`, { code: "timeout" });
      await sleep(intervalMs);
    }
  }

  readonly spaces = {
    create: async (input: ActionInputs["space.create"] & { parent?: string }): Promise<Node> =>
      this.node(nodeOf(await this.call("space.create", input), "space.create")),
    get: (r: SpaceRef): Promise<Node> => this.node(r),
    /** Every visible space (under `root`), depth first, page after page. */
    tree: (opts: { root?: SpaceRef; pageSize?: number } = {}): AsyncIterable<TreeEntry> => {
      const self = this;
      return {
        async *[Symbol.asyncIterator]() {
          let cursor: string | null | undefined;
          do {
            const page: TreePage = await self.request("GET", "/tree" + query({
              root: opts.root && ref(opts.root), cursor, limit: opts.pageSize ?? 500,
            }));
            yield* page.nodes;
            cursor = page.next_cursor;
          } while (cursor);
        },
      };
    },
    /** Visible spaces whose name or slug holds every word of `q`, with the names above them. */
    search: (q: string, opts: { root?: SpaceRef; kind?: string; archived?: boolean; limit?: number } = {}): Promise<SearchHit[]> =>
      this.request<SearchPage>("GET", "/search" + query({ q, root: opts.root && ref(opts.root), kind: opts.kind, archived: opts.archived, limit: opts.limit }))
        .then((p) => p.nodes),
    /** Moves `node` under `to` (`from`: which parent it leaves, when it has several); `dryRun`: who gains or loses access. */
    move: ((node: SpaceRef, to: SpaceRef, opts: { from?: SpaceRef; dryRun?: boolean } = {}) => {
      const input = { node: ref(node), to: ref(to), ...(opts.from ? { from: ref(opts.from) } : {}) } as ActionInputs["space.move"];
      return opts.dryRun ? this.preview("space.move", input) : this.call("space.move", input);
    }) as {
      (node: SpaceRef, to: SpaceRef, opts: { from?: SpaceRef; dryRun: true }): Promise<Preview>;
      (node: SpaceRef, to: SpaceRef, opts?: { from?: SpaceRef; dryRun?: false }): Promise<CallResult>;
    },
    rename: (node: SpaceRef, name: string) => this.call("space.rename", { node: ref(node), name } as ActionInputs["space.rename"]),
    setKind: (node: SpaceRef, kind: string) => this.call("space.set_kind", { node: ref(node), kind } as ActionInputs["space.set_kind"]),
    setVisibility: (node: SpaceRef, visibility: ActionInputs["space.set_visibility"]["visibility"]) =>
      this.call("space.set_visibility", { node: ref(node), visibility } as ActionInputs["space.set_visibility"]),
    archive: (node: SpaceRef) => this.call("space.archive", { node: ref(node) } as ActionInputs["space.archive"]),
    restore: (node: SpaceRef) => this.call("space.restore", { node: ref(node) } as ActionInputs["space.restore"]),
  };

  readonly roles = {
    grant: (node: SpaceRef, user: string, role: string) => this.call("role.grant", { node: ref(node), user, role } as ActionInputs["role.grant"]),
    revoke: (node: SpaceRef, user: string) => this.call("role.revoke", { node: ref(node), user } as ActionInputs["role.revoke"]),
  };

  readonly capabilities = {
    /** The loaded manifests (actions, account kind, secret field names, widget). */
    list: (): Promise<Manifest[]> => this.request<{ capabilities: Manifest[] }>("GET", "/capabilities").then((x) => x.capabilities),
    at: (node: SpaceRef): Promise<CapabilitiesAt> => this.request("GET", `/capabilities/at/${enc(ref(node))}`),
    where: (name: string): Promise<CapabilityWhere["spaces"]> =>
      this.request<CapabilityWhere>("GET", `/capabilities/${enc(name)}/where`).then((x) => x.spaces),
    /** Enables a capability on a space and below; `account`: its secrets (write-only, never read back). */
    enable: (node: SpaceRef, capability: string, opts: { instance?: string; settings?: Record<string, unknown>; account?: Record<string, string> } = {}) =>
      this.call("capability.enable", { node: ref(node), capability, ...opts } as ActionInputs["capability.enable"]),
    disable: (node: SpaceRef, capability: string, opts: { instance?: string } = {}) =>
      this.call("capability.disable", { node: ref(node), capability, ...opts } as ActionInputs["capability.disable"]),
    setAccount: (node: SpaceRef, capability: string, account: Record<string, string>, opts: { instance?: string } = {}) =>
      this.call("account.set", { node: ref(node), capability, account, ...opts } as ActionInputs["account.set"]),
    /** Installs on `to` what holds on `node`: its settings, and its space account sealed again by Stroma (manage on both). */
    copy: (node: SpaceRef, capability: string, to: SpaceRef, opts: { instance?: string } = {}) =>
      this.call("capability.copy", { node: ref(node), capability, to: ref(to), ...opts } as ActionInputs["capability.copy"]),
  };

  readonly accounts = {
    list: (): Promise<Accounts["accounts"]> => this.request<Accounts>("GET", "/accounts").then((x) => x.accounts),
    /** OAuth: where to send the person (`authorize_url`). */
    connect: (capability: string): Promise<Connect> => this.request("POST", `/accounts/${enc(capability)}/connect`, {}),
    /** One's own account without OAuth (an API key): write-only. */
    set: (capability: string, account: Record<string, string>, settings?: Record<string, unknown>) =>
      this.call("account.connect", { capability, account, ...(settings ? { settings } : {}) } as ActionInputs["account.connect"]),
    /** Takes one's own account away (Stroma forgets it). */
    disconnect: (capability: string) =>
      this.call("account.disconnect", { capability } as ActionInputs["account.disconnect"]),
  };

  readonly approvals = {
    /** The held calls the person may decide. */
    list: (): Promise<HeldCall[]> => this.request<{ approvals: HeldCall[] }>("GET", "/approvals").then((x) => x.approvals),
    get: (callId: string): Promise<ApprovalDetail> => this.request("GET", `/approvals/${enc(callId)}`),
    /** A decision is sent from the person's own verified device (`withDevice`): the API alone cannot decide. */
    decide: (callId: string, decision: "approve" | "reject", note?: string) =>
      this.call("approval.decide", { call: callId, decision, ...(note ? { note } : {}) } as ActionInputs["approval.decide"], { via: "device" }),
    approve: (callId: string, note?: string) => this.approvals.decide(callId, "approve", note),
    reject: (callId: string, note?: string) => this.approvals.decide(callId, "reject", note),
  };

  readonly delegations = {
    /**
     * What the person delegated to agents (`given`) and, for an agent's account, what people delegated to it
     * (`received`), newest first; live ones only unless `all` (then revoked and expired ones too).
     */
    list: (opts: { all?: boolean } = {}): Promise<Delegations> =>
      this.request("GET", "/delegations" + query({ all: opts.all ? "true" : undefined })),
    /**
     * Lets `agent` (its own account) call `actions` (names, `prefix.*` or `*`) on `node` and below, for this person,
     * never beyond their rights; until a date or for a duration (30 days by default). Sent from the person's own device
     * when one is given (`withDevice`, or `via: "device"`); through the API otherwise, where it is held until they confirm
     * it from their device in their command center.
     */
    grant: (agent: string, node: SpaceRef, actions: string[],
            opts: { until?: string; duration?: string; note?: string; via?: "api" | "device" } = {}) => {
      const { via, ...rest } = opts;
      const input = { agent, node: ref(node), actions, ...rest } as ActionInputs["delegation.grant"];
      return this.call("delegation.grant", input, { via: via ?? (this.device ? "device" : "api") });
    },
    /** Withdraws a delegation at once: by its id (`dlg_…`), or every delegation given to an agent (`@…`). */
    revoke: (idOrAgent: string) =>
      this.call("delegation.revoke", (idOrAgent.startsWith("@") ? { agent: idOrAgent } : { id: idOrAgent }) as ActionInputs["delegation.revoke"]),
  };
  readonly calls = {
    /** The person's own calls, newest first, page after page. */
    list: (opts: { pageSize?: number } = {}): AsyncIterable<CallsPage["calls"][number]> => {
      const self = this;
      return {
        async *[Symbol.asyncIterator]() {
          let cursor: string | null | undefined;
          do {
            const page: CallsPage = await self.request("GET", "/calls" + query({ cursor, limit: opts.pageSize ?? 50 }));
            yield* page.calls;
            cursor = page.next_cursor;
          } while (cursor);
        },
      };
    },
    get: (callId: string) => this.getCall(callId),
    wait: (callId: string, opts?: { timeoutMs?: number; intervalMs?: number }) => this.wait(callId, opts),
  };
}

function nodeOf(r: CallResult, action: string): string {
  if (r.status !== "done" || !r.node) throw new StromaError(`${action} is ${r.status}: ${"reason" in r ? r.reason : ""}`, { code: r.status });
  return r.node;
}

/** [method, path, body] of an operation: path parameters filled, the others in the query string. */
export function operationRequest(id: string, params: Record<string, unknown> = {}, body?: unknown): [string, string, unknown] {
  const op = (OPS as Record<string, { method: string; path: string }>)[id];
  if (!op) throw new StromaError(`unknown operation ${id}`, { code: "unknown_operation" });
  const rest: Record<string, unknown> = { ...params };
  const path = op.path.replace(/\{(\w+)\}/g, (_, k: string) => {
    const v = rest[k];
    delete rest[k];
    if (v === undefined) throw new StromaError(`${id}: ${k} is required`, { code: "invalid_input" });
    return enc(String(v));
  });
  return [op.method, path + query(rest), op.method === "GET" ? undefined : body ?? {}];
}

// ---------------------------------------------------------------------------------------------------------------
// Signing in

/** A Matrix OpenID token of any homeserver, exchanged for a Stroma session (the widget SDK's `signIn`). */
export async function signInWithOpenId(opts: { api: string; openid: OpenIDCredentials; user?: string; fetch?: FetchLike }): Promise<Stroma> {
  const session = await widgetSignIn({ api: apiUrl(opts.api), openid: opts.openid, user: opts.user, fetch: opts.fetch });
  return Stroma.from(session, { fetch: opts.fetch });
}

async function mx<T>(f: FetchLike, url: string, init: { method?: string; token?: string; body?: unknown } = {}): Promise<T> {
  const res = await f(url, {
    method: init.method ?? "GET",
    headers: { "Content-Type": "application/json", ...(init.token ? { Authorization: `Bearer ${init.token}` } : {}) },
    body: init.body === undefined ? undefined : JSON.stringify(init.body),
  });
  const json = (await res.json().catch(() => ({}))) as Record<string, any>;
  if (!res.ok) throw new StromaError(json.error || `${url}: HTTP ${res.status}`, { code: json.errcode || "matrix", status: res.status, body: json });
  return json as T;
}

/**
 * A Matrix access token of the person, on **their own** homeserver (any server): asks it for an OpenID token, which
 * Stroma checks against that same server. Kept to sign in again when the Stroma session is gone.
 */
export async function signInWithMatrix(opts: { api: string; homeserver: string; accessToken: string; userId?: string; fetch?: FetchLike }): Promise<Stroma> {
  const f = opts.fetch ?? globalThis.fetch.bind(globalThis);
  const hs = opts.homeserver.replace(/\/+$/, "");
  const userId = opts.userId ?? (await mx<{ user_id: string }>(f, `${hs}/_matrix/client/v3/account/whoami`, { token: opts.accessToken })).user_id;
  const exchange = async () => {
    const openid = await mx<OpenIDCredentials>(f, `${hs}/_matrix/client/v3/user/${enc(userId)}/openid/request_token`, {
      method: "POST", token: opts.accessToken, body: {},
    });
    return widgetSignIn({ api: apiUrl(opts.api), openid, user: userId, fetch: f });
  };
  const first = await exchange();
  const s = Stroma.from(first, {
    fetch: f,
    renew: async () => {
      const again = (await exchange()) as Session & { token: string };
      return { token: again.token, userId: again.userId };
    },
  });
  return s;
}

/**
 * A local account by its password (the homeserver's login, served by MAS when it runs): a Matrix session, then
 * `signInWithMatrix`. `close()` of the answer logs that Matrix session out.
 */
export async function signInWithPassword(opts: {
  api: string; homeserver: string; user: string; password: string; deviceName?: string; fetch?: FetchLike;
}): Promise<Stroma & { matrixToken: string; close(): Promise<void> }> {
  const f = opts.fetch ?? globalThis.fetch.bind(globalThis);
  const hs = opts.homeserver.replace(/\/+$/, "");
  const login = await mx<{ access_token: string; user_id: string }>(f, `${hs}/_matrix/client/v3/login`, {
    method: "POST",
    body: {
      type: "m.login.password",
      identifier: { type: "m.id.user", user: opts.user },
      password: opts.password,
      initial_device_display_name: opts.deviceName ?? "@matrix-stroma/sdk",
    },
  });
  const s = (await signInWithMatrix({ api: opts.api, homeserver: hs, accessToken: login.access_token, userId: login.user_id, fetch: f })) as Stroma & {
    matrixToken: string; close(): Promise<void>;
  };
  s.matrixToken = login.access_token;
  s.close = async () => {
    await mx(f, `${hs}/_matrix/client/v3/logout`, { method: "POST", token: login.access_token, body: {} }).catch(() => undefined);
  };
  return s;
}

/** What the person is shown while signing in with a device code (MAS, OAuth 2.0 device authorization grant). */
export interface DeviceCodePrompt {
  verification_uri: string;
  verification_uri_complete?: string;
  user_code: string;
  expires_in: number;
}

/**
 * Next-generation Matrix sign-in (MAS, MSC3861): discovers the homeserver's authorization server, registers this
 * client, asks for a device code, shows it with `prompt`, waits for the person to approve in their browser, then
 * signs in to Stroma with the access token obtained. Works for any homeserver delegating to an OAuth 2.0 server.
 */
export async function signInWithDeviceCode(opts: {
  api: string; homeserver: string; prompt: (p: DeviceCodePrompt) => void | Promise<void>;
  clientName?: string; clientUri?: string; fetch?: FetchLike; pollMs?: number;
}): Promise<Stroma> {
  const f = opts.fetch ?? globalThis.fetch.bind(globalThis);
  const hs = opts.homeserver.replace(/\/+$/, "");
  const meta = await mx<Record<string, string>>(f, `${hs}/_matrix/client/v1/auth_metadata`).catch(() =>
    mx<Record<string, string>>(f, `${hs}/_matrix/client/unstable/org.matrix.msc2965/auth_metadata`));
  const form = async (url: string, fields: Record<string, string>) => {
    const res = await f(url, { method: "POST", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: new URLSearchParams(fields).toString() });
    return { status: res.status, json: (await res.json().catch(() => ({}))) as Record<string, any> };
  };
  if (!meta.device_authorization_endpoint || !meta.registration_endpoint) {
    throw new StromaError("this homeserver does not offer device sign-in", { code: "unsupported" });
  }
  const client = await mx<{ client_id: string }>(f, meta.registration_endpoint, {
    method: "POST",
    body: {
      client_name: opts.clientName ?? "Stroma SDK", client_uri: opts.clientUri ?? "https://github.com/organyzm/stroma",
      application_type: "native", token_endpoint_auth_method: "none",
      grant_types: ["urn:ietf:params:oauth:grant-type:device_code", "refresh_token"], response_types: [],
    },
  });
  const deviceId = Array.from(crypto.getRandomValues(new Uint8Array(5)), (b) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ"[b % 26]).join("");
  const scope = `urn:matrix:client:api:* urn:matrix:client:device:${deviceId}`;
  const start = await form(meta.device_authorization_endpoint, { client_id: client.client_id, scope });
  if (start.status !== 200) throw new StromaError("device authorization refused", { code: "device_code", status: start.status, body: start.json });
  await opts.prompt(start.json as DeviceCodePrompt);
  let interval = Math.max(opts.pollMs ?? (start.json.interval ?? 5) * 1000, 10);
  const end = Date.now() + (start.json.expires_in ?? 600) * 1000;
  while (Date.now() < end) {
    await sleep(interval);
    const t = await form(meta.token_endpoint, {
      grant_type: "urn:ietf:params:oauth:grant-type:device_code", device_code: start.json.device_code, client_id: client.client_id,
    });
    if (t.status === 200) return signInWithMatrix({ api: opts.api, homeserver: hs, accessToken: t.json.access_token, fetch: f });
    if (t.json.error === "slow_down") interval += 5000;
    else if (t.json.error !== "authorization_pending") throw new StromaError(t.json.error_description || t.json.error || "refused", { code: t.json.error || "device_code" });
  }
  throw new StromaError("the device code expired", { code: "expired_token" });
}
