// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from "node:test";
import assert from "node:assert/strict";
import { CAPABILITIES, WidgetApi } from "../widget-api.js";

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

test("gets an OpenID token, also after the client asks the person", async () => {
  const { api, sent, deliver } = harness();
  const p = api.getOpenId();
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

test("an error from the client is reported", async () => {
  const { api, sent, deliver } = harness();
  const p = api.getOpenId();
  deliver({ ...sent.at(-1), response: { error: { message: "capabilities not negotiated" } } });
  await assert.rejects(p, /capabilities not negotiated/);
});

test("a refusal is an error", async () => {
  const { api, sent, deliver } = harness();
  const p = api.getOpenId();
  deliver({ ...sent.at(-1), response: { state: "blocked" } });
  await assert.rejects(p, /refused/);
});
