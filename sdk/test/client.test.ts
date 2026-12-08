// SPDX-License-Identifier: Apache-2.0
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  Stroma, StromaError, apiUrl, operationRequest, signInWithDeviceCode, signInWithMatrix, signInWithPassword,
} from "../src/index.ts";

type Handler = (method: string, url: URL, body: any, headers: Record<string, string>) => [number, unknown] | undefined;

/** A fetch answering from `handler`; records every request. */
function fakeFetch(handler: Handler) {
  const seen: Array<{ method: string; url: string; body: any; auth?: string }> = [];
  const f = (async (input: string | URL, init: RequestInit = {}) => {
    const url = new URL(String(input));
    const method = init.method ?? "GET";
    const headers = (init.headers ?? {}) as Record<string, string>;
    const raw = init.body ? String(init.body) : undefined;
    let body: any = raw;
    try { body = raw ? JSON.parse(raw) : undefined; } catch { /* a form */ }
    seen.push({ method, url: url.href, body, auth: headers.Authorization });
    const [status, value] = handler(method, url, body ?? raw, headers) ?? [404, { code: "not_found", error: "no route" }];
    return new Response(JSON.stringify(value), { status, headers: { "Content-Type": "application/json" } });
  }) as typeof fetch;
  return { f, seen };
}

const API = "https://stroma.acme.example/_stroma/v1";

test("the API URL gets its version", () => {
  assert.equal(apiUrl("https://stroma.acme.example"), API);
  assert.equal(apiUrl("https://stroma.acme.example/_stroma/v0/"), "https://stroma.acme.example/_stroma/v0");
});

test("operations by id fill their path and query", () => {
  assert.deepEqual(operationRequest("getNode", { node: "a b~k3x9" }), ["GET", "/nodes/a%20b~k3x9", undefined]);
  assert.deepEqual(operationRequest("search", { q: "dupont", limit: 5 }), ["GET", "/search?q=dupont&limit=5", undefined]);
  assert.deepEqual(operationRequest("callAction", { name: "space.create" }, { name: "A" }), ["POST", "/actions/space.create", { name: "A" }]);
  assert.throws(() => operationRequest("getNode", {}), (e: StromaError) => e.code === "invalid_input");
});

test("a local account signs in by password, then through its own homeserver's OpenID token", async () => {
  const { f, seen } = fakeFetch((m, u, body) => {
    if (u.pathname === "/_matrix/client/v3/login") {
      assert.equal(body.password, "pw");
      return [200, { access_token: "mx-lea", user_id: "@lea:acme.example" }];
    }
    if (u.pathname === "/_matrix/client/v3/user/%40lea%3Aacme.example/openid/request_token") {
      return [200, { access_token: "oid", matrix_server_name: "acme.example", token_type: "Bearer", expires_in: 3600 }];
    }
    if (u.pathname === "/_stroma/v1/login/openid") {
      assert.equal(body.user_id, "@lea:acme.example");
      return [200, { token: "st-1", user_id: "@lea:acme.example", expires_in: 3600 }];
    }
    if (u.pathname === "/_matrix/client/v3/logout") return [200, {}];
  });
  const s = await signInWithPassword({ api: "https://stroma.acme.example", homeserver: "https://matrix.acme.example/", user: "lea", password: "pw", fetch: f });
  assert.equal(s.userId, "@lea:acme.example");
  assert.equal(s.api, API);
  assert.equal(s.matrixToken, "mx-lea");
  await s.close();
  assert.equal(seen.at(-1)?.url, "https://matrix.acme.example/_matrix/client/v3/logout");
});

test("a person of another homeserver signs in with their server's token, and again when the session is gone", async () => {
  let sessions = 0;
  let current = "";
  const { f, seen } = fakeFetch((m, u, body, h) => {
    if (u.host === "matrix.bakery.fr" && u.pathname.endsWith("/account/whoami")) return [200, { user_id: "@dupont:bakery.fr" }];
    if (u.host === "matrix.bakery.fr" && u.pathname.includes("/openid/request_token")) {
      return [200, { access_token: "oid", matrix_server_name: "bakery.fr", token_type: "Bearer", expires_in: 60 }];
    }
    if (u.pathname === "/_stroma/v1/login/openid") {
      current = `st-${++sessions}`;
      return [200, { token: current, user_id: "@dupont:bakery.fr", expires_in: 60 }];
    }
    if (u.pathname === "/_stroma/v1/whoami") {
      return h.Authorization === `Bearer ${current}` && sessions > 1
        ? [200, { user_id: "@dupont:bakery.fr", kind: "person" }]
        : [401, { code: "unauthorized", error: "sign in first" }];
    }
  });
  const s = await signInWithMatrix({ api: API, homeserver: "https://matrix.bakery.fr", accessToken: "mx", fetch: f });
  assert.equal(s.userId, "@dupont:bakery.fr");
  const me = await s.whoami();
  assert.equal(me.user_id, "@dupont:bakery.fr");
  assert.equal(sessions, 2, "signed in again once");
  assert.ok(seen.every((r) => !r.url.includes("acme.example") || r.url.startsWith(API)), "no local server assumed");
});

function client(handler: Handler) {
  const { f, seen } = fakeFetch(handler);
  return { s: new Stroma({ api: API, token: "st", userId: "@lea:acme.example", fetch: f }), seen };
}

test("spaces: created through the write path, found by search, the tree in pages", async () => {
  const { s, seen } = client((m, u, body) => {
    if (m === "POST" && u.pathname === "/_stroma/v1/actions/space.create") {
      return [200, { status: "done", call_id: "c1", node: `${body.name.toLowerCase()}~k3x9a2`, changes: [], output: null }];
    }
    if (u.pathname === "/_stroma/v1/nodes/acme~k3x9a2") return [200, { id: "acme~k3x9a2", key: "k3x9a2", name: "Acme" }];
    if (u.pathname === "/_stroma/v1/search") return [200, { nodes: [{ id: "x~aaaa", path: ["Acme"] }], total: 1 }];
    if (u.pathname === "/_stroma/v1/tree") {
      return u.searchParams.get("cursor")
        ? [200, { nodes: [{ id: "c" }], total: 3, next_cursor: null }]
        : [200, { nodes: [{ id: "a" }, { id: "b" }], total: 3, next_cursor: "2" }];
    }
  });
  const acme = await s.spaces.create({ name: "Acme", kind: "organization" });
  assert.equal(acme.id, "acme~k3x9a2");
  assert.equal(seen[0].auth, "Bearer st");
  const hits = await s.spaces.search("dupont", { root: acme, kind: "project" });
  assert.deepEqual(hits[0].path, ["Acme"]);
  assert.match(seen.at(-1)!.url, /q=dupont&root=acme%7Ek3x9a2&kind=project/);
  const ids: string[] = [];
  for await (const n of s.spaces.tree({ pageSize: 2 })) ids.push(n.id);
  assert.deepEqual(ids, ["a", "b", "c"]);
});

test("refusals keep their stable code; a held call is waited for", async () => {
  let polls = 0;
  const { s } = client((m, u) => {
    if (u.pathname === "/_stroma/v1/actions/space.move") return [403, { status: "refused", code: "refused", error: "needs manage", call_id: "c2" }];
    if (u.pathname === "/_stroma/v1/actions/mail.send") return [202, { status: "held", call_id: "c3", reason: "waits for manage" }];
    if (u.pathname === "/_stroma/v1/calls/c3") return [200, { call_id: "c3", status: ++polls < 3 ? "held" : "done", output: { sent: true } }];
  });
  await assert.rejects(s.spaces.move("a~aaaa", "b~bbbb"), (e: StromaError) => e.code === "refused" && e.status === 403);
  const held = await s.call("mail.send", { node: "a~aaaa", to: "x@y.fr" });
  assert.equal(held.status, "held");
  const done = await s.wait(held.call_id, { intervalMs: 1 });
  assert.equal(done.status, "done");
  assert.equal(polls, 3);
  await assert.rejects(s.approvals.approve("c3"), (e: StromaError) => e.code === "needs_device");
});

test("device code sign-in through the homeserver's authorization server", async () => {
  let polls = 0;
  const { f } = fakeFetch((m, u, body) => {
    if (u.pathname === "/_matrix/client/v1/auth_metadata") {
      return [200, { device_authorization_endpoint: "https://auth.acme.example/oauth2/device", token_endpoint: "https://auth.acme.example/oauth2/token",
        registration_endpoint: "https://auth.acme.example/oauth2/registration" }];
    }
    if (u.pathname === "/oauth2/registration") return [201, { client_id: "cli1" }];
    if (u.pathname === "/oauth2/device") return [200, { device_code: "dc", user_code: "ABCD", verification_uri: "https://auth.acme.example/link", expires_in: 60, interval: 0 }];
    if (u.pathname === "/oauth2/token") return ++polls < 2 ? [400, { error: "authorization_pending" }] : [200, { access_token: "mx-dc" }];
    if (u.pathname.endsWith("/account/whoami")) return [200, { user_id: "@lea:acme.example" }];
    if (u.pathname.endsWith("/openid/request_token")) return [200, { access_token: "o", matrix_server_name: "acme.example" }];
    if (u.pathname === "/_stroma/v1/login/openid") return [200, { token: "st", user_id: "@lea:acme.example", expires_in: 60 }];
  });
  let shown = "";
  const s = await signInWithDeviceCode({ api: API, homeserver: "https://matrix.acme.example", fetch: f, pollMs: 1, prompt: (p) => { shown = p.user_code; } });
  assert.equal(shown, "ABCD");
  assert.equal(s.userId, "@lea:acme.example");
});
