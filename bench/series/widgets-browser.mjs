// SPDX-License-Identifier: AGPL-3.0-or-later
// WIDGETS series, browser part (stroma-08): runs on the operations machine with its headless Chromium (the browser
// used since stroma-03), driven over the DevTools protocol (Node's WebSocket, no dependency). bench/run.sh gives it the
// plan written by `widgets.py prepare` on the server (widget URLs as @stroma put them in the rooms, the run's spaces,
// short-lived OpenID tokens of the test accounts) and hands what it prints to `widgets.py finish`.
//
// Each widget is loaded in a minimal Matrix client: a page of ours on 127.0.0.1 that embeds the widget's URL in an
// iframe exactly as Element does (fills $matrix_user_id, $matrix_room_id, $matrix_widget_id, adds parentUrl, agrees
// capabilities, answers get_openid with the person's OpenID token). Element's own screens (sign-in, device
// verification prompts) are not what this series tests; a person checks them by hand ("Pour tester").
//
// Prints one JSON line per check ({code, label, ok, detail}) and a last line {facts}; screenshots go to SHOTS.
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";

const plan = JSON.parse(readFileSync(process.argv[2], "utf8"));
const SHOTS = process.env.SHOTS || "";
const CHROMIUM = process.env.CHROMIUM || "chromium";
const facts = {};
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const check = (code, label, ok, detail) => {
  out({ code, label, ok: !!ok, detail: ok ? "" : JSON.stringify(detail ?? "").slice(0, 400) });
  process.stderr.write(`  (browser) ${ok ? "passed" : "FAILED"} ${code}\n`);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// --- the minimal Matrix client ---------------------------------------------------------------------------------
const HOST = `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>client</title>
<style>html,body{margin:0;height:100%;overflow:hidden}iframe{display:block;border:0;width:100%;height:100%}</style>
<iframe id="f"></iframe>
<script>
const cfg = JSON.parse(decodeURIComponent(location.hash.slice(1)));
const fill = (u) => u.split("$matrix_user_id").join(encodeURIComponent(cfg.user))
  .split("$matrix_room_id").join(encodeURIComponent(cfg.room || ""))
  .split("$matrix_widget_id").join(encodeURIComponent(cfg.widgetId));
const url = fill(cfg.url) + (cfg.url.includes("?") ? "&" : "?") + "parentUrl=" + encodeURIComponent(location.href.split("#")[0]);
const f = document.getElementById("f");
const origin = new URL(url).origin;
window.addEventListener("message", (ev) => {
  if (ev.origin !== origin) return;
  const d = ev.data;
  if (!d || d.api !== "fromWidget" || d.response !== undefined) return;
  const response = d.action === "get_openid" ? { state: "allowed", ...cfg.openid } : {};
  f.contentWindow.postMessage({ ...d, response }, origin);
});
f.addEventListener("load", () => {
  const send = (action, data) => f.contentWindow.postMessage(
    { api: "toWidget", widgetId: cfg.widgetId, requestId: "h" + Math.random(), action, data }, origin);
  setTimeout(() => { send("capabilities", {}); setTimeout(() => send("notify_capabilities", { requested: [], approved: [] }), 300); }, 300);
});
f.src = url;
</script>`;

const server = createServer((req, res) => {
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
  res.end(HOST);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const HOST_URL = `http://127.0.0.1:${server.address().port}/host.html`;

// --- Chromium over the DevTools protocol -------------------------------------------------------------------------
const profile = mkdtempSync(join(tmpdir(), "stroma-widgets-"));
const chrome = spawn(CHROMIUM, ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
  "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--disable-site-isolation-trials",
  "--disable-features=IsolateOrigins,site-per-process", "--window-size=900,700", "about:blank"], { stdio: "ignore" });
let wsUrl;
for (let i = 0; i < 100 && !wsUrl; i++) {
  await sleep(200);
  const f = join(profile, "DevToolsActivePort");
  if (existsSync(f)) {
    const [port, path] = readFileSync(f, "utf8").split("\n");
    if (port && path) wsUrl = `ws://127.0.0.1:${port}${path}`;
  }
}
if (!wsUrl) throw new Error("Chromium did not start");
const ws = new WebSocket(wsUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let seq = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id && waiting.has(msg.id)) {
    const { resolve, reject } = waiting.get(msg.id);
    waiting.delete(msg.id);
    msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
  }
};
const cdp = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
  const id = ++seq;
  waiting.set(id, { resolve, reject });
  ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
});

/** Opens the widget for one person; returns helpers that act inside the widget's frame. */
async function open(cfg, size = { width: 900, height: 700 }) {
  const { targetId } = await cdp("Target.createTarget", { url: "about:blank", newWindow: false });
  const { sessionId } = await cdp("Target.attachToTarget", { targetId, flatten: true });
  await cdp("Page.enable", {}, sessionId);
  await cdp("Emulation.setDeviceMetricsOverride", { ...size, deviceScaleFactor: 1, mobile: size.width < 500 }, sessionId);
  await cdp("Page.navigate", { url: HOST_URL + "#" + encodeURIComponent(JSON.stringify(cfg)) }, sessionId);
  let ctx = null;
  const context = async () => {
    for (let i = 0; i < 60; i++) {
      const { frameTree } = await cdp("Page.getFrameTree", {}, sessionId);
      const child = frameTree.childFrames?.[0]?.frame;
      if (child && child.url.startsWith("http") && !child.url.startsWith("http://127.0.0.1")) {
        const w = await cdp("Page.createIsolatedWorld", { frameId: child.id, worldName: "bench" }, sessionId);
        return w.executionContextId;
      }
      await sleep(250);
    }
    throw new Error("the widget's frame did not load");
  };
  const evaluate = async (expression) => {
    for (let attempt = 0; attempt < 2; attempt++) {
      ctx ??= await context();
      try {
        const r = await cdp("Runtime.evaluate", { expression, contextId: ctx, returnByValue: true, awaitPromise: true }, sessionId);
        if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
        return r.result.value;
      } catch (e) {
        if (!/context|Cannot find/.test(String(e))) throw e;
        ctx = null;
      }
    }
    return undefined;
  };
  const data = () => evaluate("({...document.body.dataset, status: document.getElementById('status')?.textContent ?? ''})");
  const until = async (fn, ms = 45000) => {
    const end = Date.now() + ms;
    let last;
    while (Date.now() < end) {
      last = await data().catch((e) => ({ error: String(e) }));
      if (last && fn(last)) return last;
      await sleep(400);
    }
    return last;
  };
  const shot = async (name) => {
    if (!SHOTS) return;
    mkdirSync(SHOTS, { recursive: true });
    const { data: png } = await cdp("Page.captureScreenshot", { format: "png" }, sessionId);
    writeFileSync(join(SHOTS, name + ".png"), Buffer.from(png, "base64"));
  };
  const close = () => cdp("Target.closeTarget", { targetId }).catch(() => {});
  return { evaluate, data, until, shot, close };
}

const settled = (d) => d.state && d.state !== "loading";
const person = (who, url, extra = {}) => ({
  url, user: plan.users[who], room: plan.room, widgetId: extra.widgetId ?? "stroma-cap-mail", openid: plan.openid[extra.token ?? who],
});

try {
  // B1 Bob, member: the form is active; he sends; the manifest's approval holds it for an owner.
  const bob = await open(person("bob", plan.mail_url));
  let d = await bob.until(settled);
  const enabled = await bob.evaluate("!document.getElementById('submit').disabled && !document.getElementById('to').disabled");
  await bob.shot("mail-bob-desktop");
  check("B1", "Bob (member) opens the E-mail widget of Dupont: signed in as himself, form active, sender of Clients shown",
    d.state === "write" && d.user === plan.users.bob && enabled && /From /.test(await bob.evaluate("document.getElementById('from').textContent")), d);
  await bob.evaluate(`(() => { const s = (id, v) => { const el = document.getElementById(id); el.value = v; };
    s('to', ${JSON.stringify(plan.to)}); s('subject', ${JSON.stringify(plan.subject)}); s('text', 'Sent from the E-mail widget.');
    document.getElementById('submit').click(); return true; })()`);
  d = await bob.until((x) => x.last);
  facts.bob_call = d.call;
  check("B2", "Bob sends from the widget: through Stroma's API, held for someone who holds manage (the manifest's approval)",
    d.last === "held" && d.call && /approval/.test(d.status), d);
  await bob.close();

  // Mobile width, for the design review.
  const narrow = await open(person("bob", plan.mail_url), { width: 360, height: 640 });
  await narrow.until(settled);
  await narrow.shot("mail-bob-mobile");
  await narrow.close();

  // B3 Carla, guest: read-only, "Request access" asks the owners.
  const carla = await open(person("carla", plan.mail_url));
  d = await carla.until(settled);
  const ro = await carla.evaluate("document.getElementById('submit').disabled && document.getElementById('to').disabled && !document.getElementById('request').hidden");
  await carla.shot("mail-carla");
  check("B3", "Carla (guest) sees the widget read-only: form disabled, the reason, \"Request access\"", d.state === "read" && ro, { d, ro });
  await carla.evaluate("document.getElementById('request').click(), true");
  d = await carla.until((x) => x.last);
  check("B4", "Carla asks for access: access.request through the API, the owners (Alice) asked; nothing granted",
    d.last === "asked" && (d.asked || "").split(",").includes(plan.users.alice), d);
  await carla.close();

  // B5 Dan, no role: even with the widget's URL, nothing of the space.
  const dan = await open(person("dan", plan.mail_url));
  d = await dan.until(settled);
  const formShown = await dan.evaluate("!document.getElementById('send').hidden");
  check("B5", "Dan (no role) opening the widget's URL anyway: \"no access\", no form, no request button",
    d.state === "none" && !formShown && d.user === plan.users.dan, { d, formShown });
  await dan.close();

  // B6 an OpenID token of another account: refused by Stroma.
  const swap = await open(person("bob", plan.mail_url, { token: "carla" }));
  d = await swap.until(settled);
  check("B6", "the client gives Carla's OpenID token to Bob's widget: Stroma refuses it (openid_mismatch), nothing shown",
    d.state === "error" && d.code === "openid_mismatch", d);
  await swap.close();

  // B7 Alice, owner: sets the mailbox through the API (write-only), never in a message.
  const alice = await open(person("alice", plan.mail_url));
  d = await alice.until(settled);
  const accountShown = await alice.evaluate("!document.getElementById('account').hidden");
  await alice.evaluate(`(() => { document.getElementById('smtp').value = ${JSON.stringify(plan.smtp)};
    document.getElementById('account-set').click(); return true; })()`);
  const d2 = await alice.until((x) => x.last);
  await alice.shot("mail-alice");
  check("B7", "Alice (owner) sets the mailbox of Dupont in the widget: account.set through the API, field names only back",
    d.state === "write" && d.manage === "true" && accountShown && d2.last === "account_set"
    && !(await alice.evaluate("document.body.innerText")).includes(plan.smtp_secret), { d, d2, accountShown });
  await alice.close();

  // B8 the rewritten Tree widget, for Bob.
  const tree = await open({ ...person("bob", plan.tree_url, { widgetId: "stroma-tree" }) });
  d = await tree.until(settled);
  const names = await tree.evaluate("[...document.querySelectorAll('#tree .name')].map((e) => e.textContent)");
  await tree.shot("tree-bob");
  check("B8", "the Tree widget, rewritten on the widget SDK: Bob signed in, the run's spaces listed",
    d.state === "ready" && d.user === plan.users.bob && (names || []).includes(plan.root_name), { d, names: (names || []).slice(0, 5) });
  await tree.close();

  // B9 the widget of a command room (no space in its URL): Bob picks among the spaces where e-mail is enabled.
  const dm = await open({ ...person("bob", plan.dm_url), room: plan.dm_room });
  d = await dm.until(settled);
  const options = await dm.evaluate("[...document.getElementById('space').options].map((o) => o.textContent)");
  check("B9", "in Bob's command room the E-mail widget lists the spaces he sees where it is enabled (Clients)",
    d.state === "write" && (options || []).includes(plan.clients_name), { d, options });
  await dm.close();

  // B10 (stroma-16) the Actions widget of Bob's command center: the form of space.create built from its schema
  // (a space picked among those he sees); run through the API, as Bob.
  if (plan.actions_url) {
    const name = "Form " + plan.run;
    const act = await open({ ...person("bob", plan.actions_url.replace("action=&", "action=space.create&"), { widgetId: "stroma-actions" }), room: plan.dm_room }, { width: 1000, height: 720 });
    d = await act.until(settled);
    // stroma-18: the screen of space.create (its own, actions/stroma/space.create/widget/screen.js): the name, the
    // parent picked in the tree, the kind among those allowed there, then Create.
    const sleep = "(ms) => new Promise((r) => setTimeout(r, ms))";
    await act.evaluate(`(async () => { for (let i = 0; i < 60 && !document.getElementById('form-title'); i++) await (${sleep})(250); return true; })()`);
    const fields = await act.evaluate("[...document.querySelectorAll('[data-field]')].map((e) => e.dataset.field)");
    const parents = await act.evaluate("[...document.querySelectorAll('[data-field=\"parent\"] .tree-row')].map((e) => e.dataset.id)");
    await act.shot("actions-bob-form");
    const ran = await act.evaluate(`(async () => {
      const wait = ${sleep};
      const n = document.getElementById('f-name'); n.value = ${JSON.stringify(name)}; n.dispatchEvent(new Event('input'));
      const want = ${JSON.stringify(plan.dupont)};
      const row = [...document.querySelectorAll('[data-field="parent"] .tree-row')].find((r) => r.dataset.id === want || r.dataset.id.endsWith('~' + want.split('~').pop()));
      if (!row) return 'no parent row';
      row.click(); await wait(400);
      const kinds = [...document.querySelectorAll('[data-field="kind"] .choice')];
      const k = kinds.find((c) => c.dataset.value === 'project') ?? kinds[0];
      if (!k) return 'no kind';
      k.click(); await wait(300);
      if (document.getElementById('run').disabled) return 'run disabled: ' + document.getElementById('recap').textContent;
      document.getElementById('run').click(); return 'clicked';
    })()`);
    const d3 = await act.until((x) => x.last);
    await act.shot("actions-bob-done");
    facts.actions_call = d3.call;
    check("B10", "Bob's Actions widget (command center): the screen of space.create (the name, a parent picked in the tree of his spaces, the kind as a button), run through the API: done",
      d.state === "ready" && (fields || []).includes("parent") && (parents || []).some((x) => x === plan.dupont || x.endsWith("~" + String(plan.dupont).split("~").pop())) && d3.last === "done",
      { d, fields, ran, d3 });
    await act.close();
  }
} catch (e) {
  check("B99", "the browser part ran to the end", false, String(e?.stack ?? e));
} finally {
  out({ facts });
  try { ws.close(); } catch {}
  chrome.kill("SIGTERM");
  server.close();
  await sleep(500);
  rmSync(profile, { recursive: true, force: true });
  process.exit(0);
}
