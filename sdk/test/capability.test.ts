// SPDX-License-Identifier: Apache-2.0
import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { capability, commandRoom, fail, manifest, serve, sign, toTs, verify } from "../src/index.ts";
import type { MatrixRoomClient } from "../src/index.ts";

const SECRET = "0123456789abcdef0123456789abcdef";

test("signatures: good, changed, old, missing", () => {
  const h = sign(SECRET, "{}", 1000);
  assert.equal(verify(SECRET, h, "{}", { now: 1100 }), null);
  assert.equal(verify(SECRET, h, "{ }", { now: 1100 }), "signature does not match");
  assert.equal(verify(SECRET, h, "{}", { now: 1400 }), "signature too old");
  assert.equal(verify(SECRET, undefined, "{}"), "no signature");
  assert.equal(verify("another secret of thirty-two chars!", h, "{}", { now: 1000 }), "signature does not match");
});

const tickets = capability({
  name: "tickets",
  summary: "Tickets as task spaces.",
  calls: ["space.create"],
  subscribe: ["node.archived"],
  widget: { url: "widget/index.html", name: "Tickets" },
  actions: {
    open: {
      summary: "Open a ticket.",
      requires: "contribute",
      approval: { by: "manage", when: "agent" },
      input: { title: "string", body: "string?" },
      run: ({ input, node }) => {
        const t: string = input.title;
        const b: string | undefined = input.body;
        // @ts-expect-error: the title is a string, typed from the short form
        const n: number = input.title;
        void n;
        if (t === "boom") throw new Error("internal");
        if (t === "bad") fail("a ticket needs a real title");
        return { title: t, body: b ?? null, in: node.id };
      },
    },
    count: { requires: "view", mutates: false, kinds: ["project"], run: () => ({ n: 1 }) },
  },
});

test("the manifest Stroma reads, from the definition", () => {
  assert.equal(manifest(tickets), `# SPDX-License-Identifier: Apache-2.0
# Manifest of the capability tickets, written by @matrix-stroma/sdk from its definition: do not edit, regenerate it
# (stroma-sdk manifest <module>). Stroma reads this file; the service answers POST <url>/actions/<action>, signed.
name = "tickets"
summary = "Tickets as task spaces."
subscribe = ["node.archived"]
calls = ["space.create"]

[widget]
url = "widget/index.html"
name = "Tickets"

[actions.open]
summary = "Open a ticket."
requires = "contribute"

[actions.open.approval]
by = "manage"
when = "agent"

[actions.open.input]
title = "string"
body = "string?"

[actions.count]
requires = "view"
kinds = ["project"]
mutates = false
`);
  assert.throws(() => capability({ name: "Bad-Name", actions: {} }));
  assert.throws(() => capability({ name: "x", actions: { a: { input: { t: "strng" }, run: () => null } } }), /input.t/);
});

function body(callId: string, action: string, input: Record<string, unknown>, api: unknown = null) {
  return JSON.stringify({
    v: 1, call_id: callId, action, capability: "tickets", instance: "default",
    node: { id: "dupont~k3x9a2", key: "k3x9a2", name: "Dupont", kind: "project" },
    actor: { user: "@tom:acme.example", kind: "person" }, input, settings: null, account: null, api, at_ms: 1,
  });
}

async function post(url: string, path: string, raw: string, headers: Record<string, string>) {
  const res = await fetch(url + path, { method: "POST", body: raw, headers: { "Content-Type": "application/json", ...headers } });
  return { status: res.status, json: await res.json() as any };
}

test("serve(): signed calls run once per call ID, the others are refused", async () => {
  let runs = 0;
  const counted = capability({
    name: "tickets", actions: {
      ...tickets.actions,
      slow: { run: async () => { runs++; await new Promise((r) => setTimeout(r, 30)); return { runs }; } },
    },
  });
  const events: number[] = [];
  const withEvents = { ...counted, onEvent: (e: { seq: number }) => void events.push(e.seq) };
  const srv = await serve(withEvents as typeof counted, { port: 0, host: "127.0.0.1", secrets: { tickets: SECRET }, log: () => {} });
  try {
    const ok = body("c1", "tickets.open", { node: "dupont~k3x9a2", title: "Header" });
    const h = { "Stroma-Signature": sign(SECRET, ok), "Stroma-Call-Id": "c1" };
    let r = await post(srv.url, "/actions/tickets.open", ok, h);
    assert.deepEqual([r.status, r.json.output], [200, { title: "Header", body: null, in: "dupont~k3x9a2" }]);
    r = await post(srv.url, "/actions/tickets.open", ok, h);
    assert.equal(r.json.replayed, true, "a replay answers the first result");
    // Wrong, old or missing signatures; a call ID that differs from its header.
    assert.equal((await post(srv.url, "/actions/tickets.open", ok.replace("Header", "Footer"), h)).status, 401);
    assert.equal((await post(srv.url, "/actions/tickets.open", ok, { ...h, "Stroma-Signature": sign(SECRET, ok, 1000) })).status, 401);
    assert.equal((await post(srv.url, "/actions/tickets.open", ok, { "Stroma-Call-Id": "c1" })).status, 401);
    assert.equal((await post(srv.url, "/actions/tickets.open", ok, { ...h, "Stroma-Call-Id": "c9" })).status, 400);
    // Failures: 4xx (not retried) or 500 (retried).
    const bad = body("c2", "tickets.open", { node: "x~aaaa", title: "bad" });
    r = await post(srv.url, "/actions/tickets.open", bad, { "Stroma-Signature": sign(SECRET, bad), "Stroma-Call-Id": "c2" });
    assert.deepEqual([r.status, r.json.error], [400, "a ticket needs a real title"]);
    const boom = body("c3", "tickets.open", { node: "x~aaaa", title: "boom" });
    r = await post(srv.url, "/actions/tickets.open", boom, { "Stroma-Signature": sign(SECRET, boom), "Stroma-Call-Id": "c3" });
    assert.equal(r.status, 500);
    const unknown = body("c4", "tickets.nope", {});
    r = await post(srv.url, "/actions/tickets.nope", unknown, { "Stroma-Signature": sign(SECRET, unknown), "Stroma-Call-Id": "c4" });
    assert.equal(r.status, 404);
    // Two deliveries of the same call at once: one run.
    const slow = body("c5", "tickets.slow", {});
    const sh = { "Stroma-Signature": sign(SECRET, slow), "Stroma-Call-Id": "c5" };
    const both = await Promise.all([post(srv.url, "/actions/tickets.slow", slow, sh), post(srv.url, "/actions/tickets.slow", slow, sh)]);
    assert.deepEqual(both.map((x) => x.json.output), [{ runs: 1 }, { runs: 1 }]);
    assert.equal(runs, 1);
    // Webhooks, signed the same way.
    const ev = JSON.stringify({ v: 1, capability: "tickets", seq: 7, change: { event: { type: "node.archived" } } });
    assert.equal((await post(srv.url, "/events", ev, { "Stroma-Signature": sign(SECRET, ev), "Stroma-Call-Id": "change-7" })).status, 200);
    assert.equal((await post(srv.url, "/events", ev, { "Stroma-Signature": sign("x".repeat(32), ev) })).status, 401);
    assert.deepEqual(events, [7]);
  } finally {
    await srv.close();
  }
});

test("serve(): the action calls Stroma back with the call's bounded token", async () => {
  const seen: Array<{ url?: string; auth?: string; body: string }> = [];
  const stroma = createServer((req, res) => {
    let b = "";
    req.on("data", (c) => (b += c));
    req.on("end", () => {
      seen.push({ url: req.url, auth: req.headers.authorization, body: b });
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ status: "done", call_id: "cb", node: "ticket~zzzz", changes: [], output: null }));
    });
  });
  await new Promise<void>((r) => stroma.listen(0, "127.0.0.1", () => r()));
  const port = (stroma.address() as { port: number }).port;
  const cap = capability({
    name: "tickets", calls: ["space.create"], actions: {
      open: {
        input: { title: "string" },
        run: async ({ input, node, api }) => {
          if (!api) fail("no token");
          const r = await api.call("space.create", { name: input.title, kind: "task", parent: node.id });
          return { ticket: r.status === "done" ? r.node : null };
        },
      },
    },
  });
  const srv = await serve(cap, { port: 0, host: "127.0.0.1", secrets: SECRET, log: () => {} });
  try {
    const raw = body("c1", "tickets.open", { node: "dupont~k3x9a2", title: "Fix header" },
      { url: `http://127.0.0.1:${port}/_stroma/v1`, token: "stcap_x", expires_in: 300, calls: ["space.create"] });
    const r = await post(srv.url, "/actions/tickets.open", raw, { "Stroma-Signature": sign(SECRET, raw), "Stroma-Call-Id": "c1" });
    assert.deepEqual(r.json.output, { ticket: "ticket~zzzz" });
    assert.equal(seen[0].url, "/_stroma/v1/actions/space.create");
    assert.equal(seen[0].auth, "Bearer stcap_x");
    assert.deepEqual(JSON.parse(seen[0].body), { name: "Fix header", kind: "task", parent: "dupont~k3x9a2" });
  } finally {
    await srv.close();
    stroma.close();
  }
});

test("serve(): the widget on the capability's own origin, naming only Stroma", async () => {
  const dir = mkdtempSync(join(tmpdir(), "widget-"));
  writeFileSync(join(dir, "index.html"), '<meta name="stroma-api" content="__STROMA_API__">');
  writeFileSync(join(dir, "app.js"), "export {};");
  const cap = capability({ name: "tickets", widget: { url: "widget/index.html", dir }, actions: {} });
  const srv = await serve(cap, { port: 0, host: "127.0.0.1", secrets: SECRET, stromaApi: "https://stroma.acme.example/_stroma/v0", log: () => {} });
  try {
    const res = await fetch(srv.url + "/widget/");
    assert.equal(res.status, 200);
    assert.match(await res.text(), /content="https:\/\/stroma.acme.example\/_stroma\/v0"/);
    assert.match(res.headers.get("content-security-policy") ?? "", /connect-src https:\/\/stroma.acme.example;/);
    assert.equal((await fetch(srv.url + "/widget/app.js")).headers.get("content-type"), "text/javascript; charset=utf-8");
    assert.equal((await fetch(srv.url + "/widget/..%2F..%2Fetc%2Fpasswd")).status, 404);
    assert.equal((await fetch(srv.url + "/actions/tickets.x")).status, 404, "actions answer POST only");
  } finally {
    await srv.close();
  }
  assert.throws(() => serve(cap, { secrets: "short" }), /at least 32/);
});

test("requests from the person's device go through the command room", async () => {
  const listeners: Array<(ev: { sender: string; content: Record<string, any> }) => void> = [];
  const sent: any[] = [];
  const client: MatrixRoomClient = {
    async send(_room, content) {
      sent.push(content);
      const req = content["me.example.request.v1"] as { id: string; action: string };
      const answer = req.action === "approval.decide"
        ? { request_id: req.id, status: "done", call_id: "d1", output: { state: "done" } }
        : { request_id: req.id, status: "refused", code: "device_unsigned", reason: "sign this device" };
      setTimeout(() => {
        for (const l of [...listeners]) l({ sender: "@someone:else", content: { "me.example.response.v1": { ...answer, status: "done" } } });
        for (const l of [...listeners]) l({ sender: "@stroma_device:acme.example", content: { "me.example.response.v1": answer } });
      }, 1);
    },
    listen(_room, h) {
      listeners.push(h);
      return () => listeners.splice(listeners.indexOf(h), 1);
    },
  };
  let n = 0;
  const ch = commandRoom({ client, room: "!cmd:acme.example", ns: "me.example", stroma: "@stroma_device:acme.example", newId: () => `r${++n}` });
  const done = await ch.request("approval.decide", { call: "c3", decision: "approve" });
  assert.deepEqual(done, { status: "done", call_id: "d1", node: null, changes: [], output: { state: "done" } });
  assert.equal(sent[0].body, '!approval.decide call="c3" decision="approve"');
  await assert.rejects(ch.request("space.set_visibility", { node: "a~aaaa" }), (e: any) => e.code === "device_unsigned");
  assert.equal(listeners.length, 0, "listeners removed");
});

test("JSON Schemas become TypeScript types", () => {
  const t = toTs({
    type: "object", required: ["name"], additionalProperties: false,
    properties: { name: { $ref: "#/$defs/n" }, account: { type: "object", writeOnly: true, additionalProperties: { type: "string" } },
      decision: { enum: ["approve", "reject"] }, tags: { type: "array", items: { type: "string" } } },
    $defs: { n: { type: "string", description: "A name." } },
  }, { n: { type: "string", description: "A name." } });
  assert.equal(t, `{
  name: string;
  /** Write-only: a secret, never read back. */
  account?: Record<string, string>;
  decision?: "approve" | "reject";
  tags?: string[];
}`);
});

test("stroma-sdk manifest runs through a symbolic link, as npm installs its bin (found by the cold install trial)", () => {
  const dir = mkdtempSync(join(tmpdir(), "stroma-sdk-cli-"));
  const src = fileURLToPath(new URL("../src/", import.meta.url));
  writeFileSync(join(dir, "hello.ts"), `import { capability } from ${JSON.stringify(join(src, "index.ts"))};
export default capability({ name: "hello", actions: { say: { requires: "view", input: { text: "string" }, run: ({ input }) => input } } });
`);
  const bin = join(dir, "stroma-sdk");
  symlinkSync(join(src, "cli.ts"), bin);
  const r = spawnSync(process.execPath, ["--conditions=stroma-source", bin, "manifest", join(dir, "hello.ts"), "--out", dir], { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  assert.match(readFileSync(join(dir, "capability.toml"), "utf8"), /name = "hello"/);
});
