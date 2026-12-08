// SPDX-License-Identifier: Apache-2.0
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { manifest, serve, sign } from "@matrix-stroma/sdk";
import tickets from "./capability.ts";

test("capability.toml is the definition's manifest (npm run manifest)", () => {
  assert.equal(readFileSync(new URL("./capability.toml", import.meta.url), "utf8"), manifest(tickets));
});

test("a signed call opens a ticket through the API, as the person", async () => {
  const secret = "s".repeat(32);
  const calls: any[] = [];
  const fakeStroma = (async (url: string, init: RequestInit) => {
    calls.push({ url, auth: (init.headers as Record<string, string>).Authorization, body: JSON.parse(String(init.body)) });
    return new Response(JSON.stringify({ status: "done", call_id: "cb", node: "fix-header~zzzz", changes: [], output: null }), { status: 200 });
  }) as typeof fetch;
  const realFetch = globalThis.fetch;
  const srv = await serve(tickets, { port: 0, host: "127.0.0.1", secrets: secret, log: () => {} });
  try {
    const body = JSON.stringify({
      v: 1, call_id: "c1", action: "tickets.open", capability: "tickets", instance: "default",
      node: { id: "dupont~k3x9a2", key: "k3x9a2", name: "Dupont", kind: "project" },
      actor: { user: "@tom:acme.example", kind: "person" }, input: { node: "dupont~k3x9a2", title: "Fix header" },
      settings: null, account: null, api: { url: "https://stroma.acme.example/_stroma/v1", token: "stcap_t", expires_in: 300, calls: ["space.create"] },
      at_ms: 1,
    });
    // The action's client uses the global fetch: Stroma's API answered by a fake here.
    globalThis.fetch = ((u: any, i: any) => (String(u).startsWith("https://stroma.acme.example") ? fakeStroma(u, i) : realFetch(u, i))) as typeof fetch;
    const ok = await realFetch(srv.url + "/actions/tickets.open", {
      method: "POST", body, headers: { "Stroma-Signature": sign(secret, body), "Stroma-Call-Id": "c1" },
    });
    assert.deepEqual((await ok.json()).output, { ticket: "fix-header~zzzz", title: "Fix header", opened_by: "@tom:acme.example", in: "dupont~k3x9a2" });
    assert.equal(calls[0].url, "https://stroma.acme.example/_stroma/v1/actions/space.create");
    assert.equal(calls[0].auth, "Bearer stcap_t");
    assert.deepEqual(calls[0].body, { name: "Fix header", kind: "task", parent: "dupont~k3x9a2" });
  } finally {
    globalThis.fetch = realFetch;
    await srv.close();
  }
});
