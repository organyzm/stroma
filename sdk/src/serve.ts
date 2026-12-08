// SPDX-License-Identifier: Apache-2.0
// serve(): the HTTP endpoint of one or more capabilities. Stroma calls POST /actions/<capability>.<action>, signed;
// this server checks the signature (5-minute window), runs each call once per call ID (a retry or a replay gets the
// first answer), hands the action the account, settings and a client bound to the call's token, relays the changes
// it subscribed to (POST /events), and publishes the capability's widget on its own origin.

import { createServer } from "node:http";
import type { IncomingMessage, Server, ServerResponse } from "node:http";
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { extname, join, normalize, dirname } from "node:path";
import { Stroma } from "./client.ts";
import type { CallBody, Capability, ChangeEvent } from "./capability.ts";
import { verify } from "./signature.ts";

/** Thrown by an action's `run`: the call failed for a reason the person should see, and is not retried (4xx). */
export class CapabilityError extends Error {
  status: number;
  constructor(message: string, status = 400) {
    super(message);
    this.name = "CapabilityError";
    this.status = status >= 400 && status < 500 ? status : 400;
  }
}

/** Fails the call (4xx: not retried by Stroma). */
export function fail(message: string, status = 400): never {
  throw new CapabilityError(message, status);
}

/** Where the outputs of done calls are kept, so that a replay answers the first result. */
export interface CallStore {
  get(callId: string): unknown | undefined;
  set(callId: string, output: unknown): void;
}

/** In memory (lost on restart). */
export function memoryStore(): CallStore {
  const m = new Map<string, unknown>();
  return { get: (k) => m.get(k), set: (k, v) => void m.set(k, v) };
}

/** A JSON-lines file (`{call_id, output}` per line), read at start: replays survive a restart. */
export function fileStore(path: string): CallStore {
  const m = new Map<string, unknown>();
  try {
    for (const line of readFileSync(path, "utf8").split("\n")) {
      if (line.trim()) {
        const e = JSON.parse(line);
        m.set(e.call_id, e.output);
      }
    }
  } catch {
    mkdirSync(dirname(path), { recursive: true });
  }
  return {
    get: (k) => m.get(k),
    set: (k, v) => {
      m.set(k, v);
      appendFileSync(path, JSON.stringify({ call_id: k, output: v }) + "\n");
    },
  };
}

export interface ServeOptions {
  port?: number;
  host?: string;
  /**
   * The signing secret shared with Stroma (`signing_secret` of the service): one for all, or per capability name.
   * Default: `STROMA_SIGNING_SECRET_<NAME>`, then `STROMA_SIGNING_SECRET` (or the same with `_FILE`).
   */
  secrets?: string | Record<string, string>;
  /** Where browsers reach Stroma's API (`https://stroma.acme.example/_stroma/v0`): the widget talks to it only. */
  stromaApi?: string;
  /** Default: `STATE_DIR/calls.jsonl` when `STATE_DIR` is set, else memory. */
  store?: CallStore;
  tolerance?: number;
  /** One line per request (never a body nor a secret). Default: stderr. */
  log?: (line: string) => void;
}

export interface Served {
  server: Server;
  port: number;
  url: string;
  close(): Promise<void>;
}

function envSecret(name: string): string | undefined {
  const up = name.toUpperCase();
  for (const k of [`STROMA_SIGNING_SECRET_${up}`, "STROMA_SIGNING_SECRET"]) {
    if (process.env[k]) return process.env[k];
    const f = process.env[`${k}_FILE`];
    if (f) return readFileSync(f, "utf8").trim();
  }
  return undefined;
}

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8", ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png",
  ".ico": "image/x-icon", ".woff2": "font/woff2",
};

function answer(res: ServerResponse, status: number, value: unknown) {
  const data = JSON.stringify(value);
  res.writeHead(status, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(data) });
  res.end(data);
}

function readBody(req: IncomingMessage, limit = 1 << 20): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    req.on("data", (c: Buffer) => {
      size += c.length;
      if (size > limit) {
        reject(new CapabilityError("body too large", 413));
        req.destroy();
      } else chunks.push(c);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}

/** The request handler of `caps` (for your own server); `serve()` listens with it. */
export function handler(caps: Capability | Capability[], opts: ServeOptions = {}) {
  const list = Array.isArray(caps) ? caps : [caps];
  const byName = new Map(list.map((c) => [c.name, c]));
  const secretOf = (name: string): string | undefined =>
    typeof opts.secrets === "string" ? opts.secrets : opts.secrets?.[name] ?? envSecret(name);
  for (const c of list) {
    const s = secretOf(c.name);
    if (!s || s.length < 32) throw new Error(`capability ${c.name}: a signing secret of at least 32 characters is required`);
  }
  const store = opts.store ?? (process.env.STATE_DIR ? fileStore(join(process.env.STATE_DIR, "calls.jsonl")) : memoryStore());
  const running = new Map<string, Promise<[number, unknown]>>();
  const log = opts.log ?? ((l: string) => process.stderr.write(l + "\n"));
  const stroma = opts.stromaApi?.replace(/\/+$/, "");
  const stromaOrigin = stroma ? new URL(stroma).origin : null;
  const widgets = list
    .filter((c) => c.widget?.dir && !/^https?:/.test(c.widget.url))
    .map((c) => ({ base: "/" + c.widget!.url.replace(/^\/+/, "").replace(/[^/]*$/, ""), dir: c.widget!.dir! }));

  const runCall = async (cap: Capability, actionName: string, call: CallBody): Promise<[number, unknown]> => {
    const done = store.get(call.call_id);
    if (done !== undefined) return [200, { output: done, replayed: true }];
    const action = cap.actions[actionName];
    const api = call.api ? new Stroma({ api: call.api.url, token: call.api.token, userId: call.actor.user }) : null;
    try {
      const output = await action.run({
        input: call.input as any, account: call.account, settings: call.settings ?? {}, actor: call.actor, node: call.node,
        callId: call.call_id, instance: call.instance, api, call,
      });
      const value = output === undefined ? null : output;
      store.set(call.call_id, value);
      return [200, { output: value }];
    } catch (e) {
      if (e instanceof CapabilityError) return [e.status, { error: e.message }];
      log(`${cap.name}.${actionName} ${call.call_id}: ${(e as Error)?.name ?? "error"}`);
      return [500, { error: "the capability failed; Stroma will retry" }];
    }
  };

  const serveWidget = (path: string, res: ServerResponse): boolean => {
    const w = widgets.find((x) => path.startsWith(x.base));
    if (!w || !stroma || !stromaOrigin) return false;
    const rel = normalize(path.slice(w.base.length) || "index.html");
    if (rel.startsWith("..") || rel.includes("\0")) return false;
    let data: Buffer;
    try {
      data = readFileSync(join(w.dir, rel));
    } catch {
      return false;
    }
    if (rel === "index.html") data = Buffer.from(data.toString("utf8").replaceAll("__STROMA_API__", stroma.replace(/"/g, "&quot;")));
    res.writeHead(200, {
      "Content-Type": TYPES[extname(rel)] ?? "application/octet-stream",
      "Content-Length": data.length,
      "Cache-Control": "no-cache",
      "Content-Security-Policy": `default-src 'none'; script-src 'self' ${stromaOrigin}; style-src 'self'; connect-src ${stromaOrigin}; img-src 'self' data:; base-uri 'none'; form-action 'none'`,
      "X-Content-Type-Options": "nosniff",
    });
    res.end(data);
    return true;
  };

  return async (req: IncomingMessage, res: ServerResponse) => {
    const path = (req.url ?? "/").split("?")[0];
    log(`${req.method} ${path}`);
    try {
      if (req.method === "GET") {
        if (path === "/healthz") return answer(res, 200, { ok: true, capabilities: list.map((c) => c.name) });
        if (serveWidget(path, res)) return;
        return answer(res, 404, { error: "not found" });
      }
      if (req.method !== "POST") return answer(res, 405, { error: "method not allowed" });
      const raw = await readBody(req);
      let body: any;
      try {
        body = JSON.parse(raw.toString("utf8"));
      } catch {
        body = null;
      }
      const capName: string | undefined = path === "/events" ? body?.capability : path.match(/^\/actions\/([a-z][a-z0-9_]*)\./)?.[1];
      const cap = capName ? byName.get(capName) : undefined;
      if (!cap) return answer(res, 404, { error: "unknown capability" });
      const why = verify(secretOf(cap.name)!, req.headers["stroma-signature"] as string | undefined, raw, { tolerance: opts.tolerance });
      if (why) return answer(res, 401, { error: why });
      if (body === null || typeof body !== "object") return answer(res, 400, { error: "not JSON" });
      if (path === "/events") {
        if (cap.onEvent) await cap.onEvent(body as ChangeEvent);
        return answer(res, 200, { ok: true });
      }
      const actionName = path.slice(`/actions/${cap.name}.`.length);
      if (!Object.hasOwn(cap.actions, actionName)) return answer(res, 404, { error: "unknown action" });
      const call = body as CallBody;
      if (!call.call_id || call.call_id !== req.headers["stroma-call-id"]) {
        return answer(res, 400, { error: "call_id missing or different from Stroma-Call-Id" });
      }
      // One run per call ID: a retry arriving while the first runs waits for it.
      let p = running.get(call.call_id);
      if (!p) {
        p = runCall(cap, actionName, call).finally(() => running.delete(call.call_id));
        running.set(call.call_id, p);
      }
      const [status, value] = await p;
      return answer(res, status, value);
    } catch (e) {
      if (e instanceof CapabilityError) return answer(res, e.status, { error: e.message });
      return answer(res, 500, { error: "internal error" });
    }
  };
}

/** Serves `caps` over HTTP (`port`, default `PORT` or 8090). */
export function serve(caps: Capability | Capability[], opts: ServeOptions = {}): Promise<Served> {
  const h = handler(caps, { stromaApi: process.env.STROMA_API_URL, ...opts });
  const server = createServer((req, res) => void h(req, res));
  const port = opts.port ?? Number(process.env.PORT ?? 8090);
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, opts.host ?? "0.0.0.0", () => {
      const addr = server.address();
      const p = typeof addr === "object" && addr ? addr.port : port;
      resolve({
        server, port: p, url: `http://127.0.0.1:${p}`,
        close: () => new Promise<void>((r) => server.close(() => r())),
      });
    });
  });
}
