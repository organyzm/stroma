// SPDX-License-Identifier: Apache-2.0
import { test } from "node:test";
import assert from "node:assert/strict";
import { CAPABILITIES, Session, StromaError, WidgetApi, access, signIn, widgetParams } from "../index.js";

function harness() {
  const sent = [];
  const listeners = [];
  const target = { postMessage: (m) => sent.push(m) };
  const source = { addEventListener: (_t, f) => listeners.push(f), removeEventListener: () => {} };
  const api = new WidgetApi({ widgetId: "w1", origin: "https://element.example", target, source }).start();
  const deliver = (data, origin = "https://element.example") => listeners.forEach((f) => f({ data, origin }));
  return { api, sent, deliver };
}

test("answers the client's capability request", () => {
  const { sent, deliver } = harness();
  deliver({ api: "toWidget", widgetId: "w1", requestId: "r1", action: "capabilities", data: {} });
  assert.deepEqual(sent[0].response, { capabilities: CAPABILITIES });
  deliver({ api: "toWidget", widgetId: "other", requestId: "r2", action: "capabilities", data: {} });
  deliver({ api: "toWidget", widgetId: "w1", requestId: "r3", action: "capabilities", data: {} }, "https://evil.example");
  assert.equal(sent.length, 1, "other widgets and origins are ignored");
});

test("gets OpenID credentials, also after the client asks the person", async () => {
  const { api, sent, deliver } = harness();
  const p = api.getOpenIDCredentials();
  const req = sent.at(-1);
  assert.equal(req.action, "get_openid");
  deliver({ ...req, response: { state: "request" } });
  await new Promise((r) => setImmediate(r));
  deliver({ api: "toWidget", widgetId: "w1", requestId: "c9", action: "openid_credentials",
    data: { state: "allowed", original_request_id: req.requestId, access_token: "tok", matrix_server_name: "example.org" } });
  const got = await p;
  assert.equal(got.access_token, "tok");
  assert.deepEqual(sent.at(-1).response, {}, "the credentials message is acknowledged");
});

test("an error or a refusal from the client is reported", async () => {
  let h = harness();
  let p = h.api.getOpenIDCredentials();
  h.deliver({ ...h.sent.at(-1), response: { error: { message: "capabilities not negotiated" } } });
  await assert.rejects(p, /capabilities not negotiated/);
  h = harness();
  p = h.api.getOpenId();
  h.deliver({ ...h.sent.at(-1), response: { state: "blocked" } });
  await assert.rejects(p, /refused/);
});

test("widget parameters: what the client did not fill is absent", () => {
  const p = widgetParams("?node=$matrix_room_id&widgetId=w1&parentUrl=https%3A%2F%2Felement.example&user=%40bob%3Aa.example"
    + "&stroma_api=https%3A%2F%2Fstroma.a.example%2F_stroma%2Fv0&capability=mail&room=$matrix_room_id");
  assert.equal(p.node, null);
  assert.equal(p.room, null);
  assert.equal(p.widgetId, "w1");
  assert.equal(p.user, "@bob:a.example");
  assert.equal(p.capability, "mail");
  assert.equal(p.stromaApi, "https://stroma.a.example/_stroma/v0");
  assert.equal(widgetParams("?node=k3x9z2").node, "k3x9z2");
});

/** A fake API: routes "METHOD path" -> [status, body]; records requests. */
function fakeApi(routes) {
  const calls = [];
  const f = async (url, init) => {
    const path = url.replace("https://s.example/_stroma/v0", "");
    calls.push({ method: init.method, path, body: init.body && JSON.parse(init.body), auth: init.headers?.Authorization });
    const [status, body] = routes[`${init.method} ${path}`] ?? [404, { code: "not_found", error: "no route" }];
    return { ok: status < 300, status, statusText: "", json: async () => body };
  };
  return { f, calls };
}

test("sign-in sends who the client says it is; another account is refused", async () => {
  const { f, calls } = fakeApi({ "POST /login/openid": [200, { token: "stv0_x", user_id: "@bob:a.example" }] });
  const s = await signIn({ api: "https://s.example/_stroma/v0/", openid: { access_token: "t", matrix_server_name: "a.example" },
    user: "@bob:a.example", fetch: f });
  assert.equal(s.userId, "@bob:a.example");
  assert.equal(calls[0].body.user_id, "@bob:a.example");
  assert.equal(calls[0].body.token_type, "Bearer");
  const refused = fakeApi({ "POST /login/openid": [401, { code: "openid_mismatch", error: "this token belongs to @carla:a.example" }] });
  await assert.rejects(
    signIn({ api: "https://s.example/_stroma/v0", openid: { access_token: "t", matrix_server_name: "a.example" }, user: "@bob:a.example", fetch: refused.f }),
    (e) => e instanceof StromaError && e.code === "openid_mismatch" && e.status === 401,
  );
});

test("calls carry the session; done, held and refused are told apart", async () => {
  const { f, calls } = fakeApi({
    "POST /actions/mail.send": [202, { status: "held", call_id: "c1", reason: "needs an approval" }],
    "POST /actions/space.archive": [403, { status: "refused", code: "refused", error: "guest on Acme: contribute needed" }],
  });
  const s = new Session({ api: "https://s.example/_stroma/v0", token: "stv0_x", userId: "@bob:a.example", fetch: f });
  const held = await s.call("mail.send", { node: "k3x9a2", to: "a@b.example", subject: "Hi" });
  assert.equal(held.status, "held");
  assert.equal(calls[0].auth, "Bearer stv0_x");
  await assert.rejects(s.call("space.archive", { node: "k3x9a2" }), (e) => e.code === "refused" && /contribute/.test(e.message));
});

test("access: write, read-only or nothing, from what Stroma answers", async () => {
  const routes = {
    "GET /nodes/k3x9a2": [200, { key: "k3x9a2", name: "Dupont" }],
    "GET /nodes/p7d2q0": [404, { code: "not_found", error: "no space" }],
    "GET /actions": [200, { actions: [{ name: "mail.send", input_schema: { "x-stroma": { targets: [{ role: "node", field: "node", permission: "contribute" }] } } }] }],
  };
  const as = (allowed) => {
    const { f, calls } = fakeApi({ ...routes, "GET /can?permission=contribute&node=k3x9a2": [200, { allowed, reason: allowed ? "member on Acme" : "guest on Acme" }] });
    return { s: new Session({ api: "https://s.example/_stroma/v0", token: "t", userId: "@x:a.example", fetch: f }), calls };
  };
  let { s } = as(true);
  assert.equal((await access(s, { node: "k3x9a2", action: "mail.send" })).state, "write");
  ({ s } = as(false));
  const ro = await access(s, { node: "k3x9a2", action: "mail.send" });
  assert.equal(ro.state, "read");
  assert.equal(ro.permission, "contribute");
  assert.equal((await access(s, { node: "p7d2q0" })).state, "none");
  assert.equal((await access(s, { node: null })).state, "none");
});

test("request access is the action access.request", async () => {
  const { f, calls } = fakeApi({ "POST /actions/access.request": [200, { status: "done", output: { asked: ["@alice:a.example"] } }] });
  const s = new Session({ api: "https://s.example/_stroma/v0", token: "t", userId: "@carla:a.example", fetch: f });
  const out = await s.requestAccess("k3x9a2", "contribute", "to send the quote");
  assert.deepEqual(out.output.asked, ["@alice:a.example"]);
  assert.deepEqual(calls[0].body, { node: "k3x9a2", permission: "contribute", reason: "to send the quote" });
});
