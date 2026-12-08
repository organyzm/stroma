// oz-stroma-00 (throwaway): drives the app's matrix-sdk build (web/pkg) in headless Chromium against the oz-stroma bench.
// node oz00/driver.mjs <verified|tofu|reset> ; the plan (H2PLAN from bench/oz00/h2.py setup) comes on stdin.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { mkdtempSync, existsSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const APP = dirname(dirname(fileURLToPath(import.meta.url)));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const mode = process.argv[2];
const plan = JSON.parse(readFileSync(0, "utf8").split("\n").find((l) => l.startsWith("H2PLAN ")).slice(7));
const SHOT = process.env.OZ00_SHOT;
const PAGE = readFileSync(join(APP, "oz00", "page.html"));
const server = createServer((req, res) => {
  const u = req.url.split("?")[0];
  if (u === "/" || u === "/oz00.html") { res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" }); return res.end(PAGE); }
  const f = join(APP, "web", u.replace(/\.\./g, ""));
  if (u.startsWith("/pkg/") && existsSync(f)) {
    res.writeHead(200, { "Content-Type": u.endsWith(".wasm") ? "application/wasm" : "text/javascript" });
    return res.end(readFileSync(f));
  }
  res.writeHead(404); res.end();
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const URL0 = "http://127.0.0.1:" + server.address().port + "/oz00.html";

const profile = mkdtempSync(join(tmpdir(), "oz00-"));
const chrome = spawn(process.env.CHROMIUM || "chromium", ["--headless=new", "--remote-debugging-port=0", "--user-data-dir=" + profile,
  "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--window-size=1200,900", "about:blank"], { stdio: "ignore" });
let wsUrl;
for (let i = 0; i < 100 && !wsUrl; i++) {
  await sleep(200);
  const f = join(profile, "DevToolsActivePort");
  if (existsSync(f)) { const [port, path] = readFileSync(f, "utf8").split("\n"); if (port && path) wsUrl = "ws://127.0.0.1:" + port + path; }
}
const ws = new WebSocket(wsUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let seq = 0; const waiting = new Map();
ws.onmessage = (m) => { const msg = JSON.parse(m.data); if (msg.id && waiting.has(msg.id)) { const { resolve, reject } = waiting.get(msg.id); waiting.delete(msg.id); msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result); } };
const cdp = (method, params = {}, sessionId) => new Promise((resolve, reject) => { const id = ++seq; waiting.set(id, { resolve, reject }); ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) })); });
const { targetId } = await cdp("Target.createTarget", { url: "about:blank" });
const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
await cdp("Page.enable", {}, sessionId);
await cdp("Emulation.setDeviceMetricsOverride", { width: 1200, height: 900, deviceScaleFactor: 1, mobile: false }, sessionId);
await cdp("Page.navigate", { url: URL0 }, sessionId);
await sleep(1500);
const step = async (cmd, label) => {
  const r = await cdp("Runtime.evaluate", { expression: "step(" + JSON.stringify(cmd) + "," + JSON.stringify(label || "") + ")", awaitPromise: true, returnByValue: true }, sessionId);
  const v = r.exceptionDetails ? { ok: false, error: r.exceptionDetails.exception?.description || r.exceptionDetails.text } : r.result.value;
  console.log("STEP " + (label || cmd.op) + " " + JSON.stringify(v).slice(0, 2500));
  return v;
};
const D = plan.domain, ME = "@organyzm:" + D, DEV = "@organyzm_device:" + D, NS = plan.ns;
const basic = "Basic " + Buffer.from("stroma:" + plan.code).toString("base64");
const flows = async () => (await (await fetch(plan.verify + "/flows", { headers: { Authorization: basic, Accept: "application/json" } })).json()).flows;
const request = (id, action, input, body) => ({ msgtype: "m.text", body, [NS + ".request.v1"]: { id, action, input } });
const tag = plan.tag + "-" + Date.now().toString(36);

async function secureRoom() {
  await step({ op: "accept_invites", secs: 8 }, "rooms of the roles (invitations already there)");
  const d = await step({ op: "dm", to: ME, text: "!secure", secs: 60 }, "DM @organyzm: !secure");
  const inv = await step({ op: "accept_invites", secs: 60 }, "accept invitation of @organyzm_device");
  return { dm: d.value?.room, room: inv.value?.joined?.[0]?.room };
}

try {
  if (mode === "verified" || mode === "tofu") {
    const user = plan.users[mode];
    await step({ op: "login", hs: plan.hs, user, password: plan.pw[user], store: "oz00-" + user + "-" + tag }, "login " + user + " (MAS, password)");
    await step({ op: "xs_status" }, "cross-signing before");
    await step({ op: "bootstrap" }, "bootstrap_cross_signing_if_needed (first upload under MAS)");
    const { dm, room } = await secureRoom();
    const r1 = await step({ op: "send", room, from: DEV, key: NS + ".response.v1", secs: 60,
      content: request("oz00-" + tag + "-1", "space.create", { name: "Essai " + mode, kind: "project", parent: plan.web }, "create project Essai under Web") },
      "request.v1 space.create (encrypted, before any verification)");
    if (mode === "verified") {
      const vs = await step({ op: "verify_start", user: DEV }, "verify @organyzm_device by emojis");
      const fl = (await flows()).filter((f) => f.user.startsWith("@" + plan.users.verified + ":"));
      console.log("STEP verify page flows " + JSON.stringify(fl.map((f) => ({ state: f.state, emojis: f.emojis.map((e) => e[0]).join("") }))));
      const same = fl.find((f) => f.state === "emojis" && f.emojis.map((e) => e[1]).join(",").toLowerCase() === (vs.value?.emojis || []).map((e) => e.split(" ").slice(1).join(" ")).join(",").toLowerCase());
      console.log("STEP emojis match " + JSON.stringify({ app: vs.value?.emojis, page: same ? same.emojis : null }));
      if (same) {
        const c = await fetch(plan.verify + "/flows/" + same.id + "/confirm", { method: "POST", headers: { Authorization: basic, Accept: "application/json" } });
        console.log("STEP page confirm " + c.status + " " + (await c.text()).slice(0, 200));
      }
      await step({ op: "verify_finish" }, "app confirms (SAS)");
      await sleep(3000);
      await step({ op: "send", room, from: DEV, key: NS + ".response.v1", secs: 60,
        content: request("oz00-" + tag + "-2", "space.create", { name: "Essai verified 2", kind: "project", parent: plan.web }, "create project Essai2 under Web") },
        "request.v1 space.create (encrypted, after verification)");
      await step({ op: "send", room, from: DEV, key: NS + ".response.v1", secs: 60,
        content: request("oz00-" + tag + "-2", "space.create", { name: "Essai verified 2", kind: "project", parent: plan.web }, "same request ID again") },
        "same request ID again (replay)");
    } else {
      await step({ op: "send", room, from: DEV, key: NS + ".response.v1", secs: 60,
        content: request("oz00-" + tag + "-3", "space.set_visibility", { node: plan.web, visibility: "internal" }, "set visibility of Web") },
        "request.v1 space.set_visibility (device-only) encrypted");
      await step({ op: "dm", to: ME, room: dm, secs: 60,
        content: request("oz00-" + tag + "-4", "space.set_visibility", { node: plan.web, visibility: "private" }, "set visibility of Web (clear DM)") },
        "same device-only action in the clear DM");
    }
    await step({ op: "identity", user: DEV }, "Stroma's device as the app sees it");
    await step({ op: "xs_status" }, "cross-signing after");
  } else if (mode === "smoke") {
    await step({ op: "xs_status" }, "smoke: wasm loaded, not signed in");
  } else if (mode === "reset2") {
    const user = plan.users.tofu;
    await step({ op: "login", hs: plan.hs, user, password: plan.pw[user], store: "oz00-a-" + tag }, "login " + user + ", device A");
    await step({ op: "bootstrap" }, "device A: first upload (no identity yet)");
    await step({ op: "login", hs: plan.hs, user, password: plan.pw[user], store: "oz00-b-" + tag }, "login " + user + ", device B (new browser, same account)");
    await step({ op: "xs_status" }, "device B: cross-signing before");
    await step({ op: "bootstrap" }, "device B: bootstrap_cross_signing_if_needed (an identity exists, no MAS approval)");
    await step({ op: "reset" }, "device B: bootstrap_cross_signing (reset of the identity) without MAS approval");
  } else if (mode === "reset") {
    await step({ op: "login", hs: plan.hs, user: "bob", password: plan.pw.bob, store: "oz00-bob-" + tag }, "login bob, new device (Bob already has an identity)");
    await step({ op: "xs_status" }, "cross-signing before");
    await step({ op: "bootstrap" }, "bootstrap_cross_signing_if_needed (an identity exists)");
    await step({ op: "reset" }, "bootstrap_cross_signing (reset) without MAS approval");
  }
} catch (e) {
  console.log("STEP driver-error " + String(e).slice(0, 500));
}
if (SHOT) {
  const { data } = await cdp("Page.captureScreenshot", { format: "png", captureBeyondViewport: true }, sessionId);
  writeFileSync(SHOT, Buffer.from(data, "base64"));
  console.log("SHOT " + SHOT);
}
chrome.kill(); server.close(); ws.close();
await sleep(500); try { rmSync(profile, { recursive: true, force: true }); } catch {}
process.exit(0);
