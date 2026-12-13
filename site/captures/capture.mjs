// SPDX-License-Identifier: AGPL-3.0-or-later
// The site's screenshots: builds Acme Studio (README Quickstart) on the Stroma test bench and drives Element Web as
// Lea (owner), Tom (member of Website redesign) and Ms Dupont (guest of Homepage); Claude, Tom's agent, talks to the
// MCP server. Every picture is a real screen of Element Web, or of a page the bench serves (Stroma's verification page,
// Mailpit), said so in its entry of site/img/captures.json; nothing is drawn or retouched.
// Run through run.sh (bench lock, reset, accounts). Options: --from <step> --until <step> --out <dir>.
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { loadEnv } from "./env.mjs";
import { buildAcme, signIn } from "./scenario.mjs";
import { Person } from "./element.mjs";
import { Agent } from "./agent.mjs";

const env = loadEnv();
const args = process.argv.slice(2);
const opt = (k) => { const i = args.indexOf(k); return i >= 0 ? args[i + 1] : undefined; };
const OUT = opt("--out") || path.join(env.root, "site/img/raw");
fs.mkdirSync(OUT, { recursive: true });
const state = fs.existsSync(env.state) ? JSON.parse(fs.readFileSync(env.state, "utf8")) : {};
const save = () => fs.writeFileSync(env.state, JSON.stringify(state, null, 1));
const shots = state.shots || (state.shots = {});
const people = {};
const STROMA = env.user("stroma"), DEVICE = env.user("stroma_device");
async function person(u) { return people[u] || (people[u] = await new Person(env, u).open()); }

/** A screenshot and its entry: whose account, which screen (written to captures.json at the end). */
async function shot(p, name, screen, opts = {}) {
  const page = opts.page || p.page;
  // The pointer rests on the composer: no tooltip, no hover menu in the picture.
  if (!opts.page) { const vp = page.viewportSize(); await page.mouse.move(Math.round(vp.width * 0.6), vp.height - 28); }
  await page.waitForTimeout(opts.settle ?? 1500);
  await page.screenshot({ path: path.join(OUT, name + ".png") });
  shots[name] = { account: p?.id || null, client: opts.client || "Element Web " + state.elementVersion, screen,
                  at: new Date().toISOString() };
  save(); console.log("shot", name, "|", shots[name].account, "|", screen);
}
const ids = () => state.ids;
const cmd = async (p, text, answer, timeout) => {
  const room = state.cmd[p.user];
  await p.goRoom(room);
  const before = (await p.messages(room, DEVICE)).length;
  await p.send(text);
  const t0 = Date.now();
  for (;;) {
    const m = await p.messages(room, DEVICE);
    const fresh = m.slice(before).filter((x) => new RegExp(answer, "i").test(x.body));
    if (fresh.length) return fresh[fresh.length - 1];
    if (Date.now() - t0 > (timeout || 90000)) throw new Error(p.user + ": no answer /" + answer + "/ to " + text + ": " + JSON.stringify(m.slice(before)));
    await p.page.waitForTimeout(1500);
  }
};

const steps = {
  async login() {
    state.elementVersion = (await fetch(env.element + "/version").then((r) => r.text())).trim();
    for (const u of ["lea", "tom", "dupont"]) await person(u);
    save();
  },

  async setup() {
    state.ids = await buildAcme(env); save(); console.log(state.ids);
    await new Promise((r) => setTimeout(r, 8000));
    for (const u of ["lea", "tom", "dupont"]) await (await person(u)).joinInvites(4);
  },

  async commandRooms() {
    // stroma-16: each person's command center and Impulse room are opened by Stroma's device when they get a role.
    state.cmd ||= {}; state.imp ||= {};
    for (const u of ["lea", "tom", "dupont"]) {
      const p = await person(u);
      state.cmd[u] ||= await p.waitRoomFrom(DEVICE, "Command center"); save();
      state.imp[u] ||= await p.waitRoomFrom(DEVICE, "Impulse"); save();
      console.log(u, "command center", state.cmd[u], "Impulse", state.imp[u]);
    }
  },

  async verify() {
    const lea = await person("lea");
    const text = await lea.verifyStroma(state.cmd.lea, env.verify, async (pg, vp) => {
      await shot(lea, "forge-emoji-element", "Element Web: Lea verifies Stroma by emojis, from the member Stroma of her command center");
      // Opened next to Lea's Element, but not as her Matrix account: the page asks the Stroma host's code (HTTP Basic).
      await shot(null, "forge-emoji-page", "Stroma's verification page (/_stroma/verify, served by Stroma over HTTPS, not Element): the same emojis",
                 { page: vp, client: "Chromium, Stroma's verification page" });
    });
    console.log("lea verify page:", text.slice(0, 300).replace(/\n/g, " "));
    const tom = await person("tom");
    await tom.verifyStroma(state.cmd.tom, env.verify);
    await lea.goRoom(state.cmd.lea);
    await shot(lea, "forge-verified", "Element Web: Lea's command center with Stroma, after the verification");
  },

  async visibility() {
    // buildAcme asked space.set_visibility through the API (a session the homeserver alone vouches for); the bench's
    // model keeps it for the person's own device: Stroma asked Lea in her Impulse room. She approves from Element.
    const lea = await person("lea");
    await lea.goRoom(state.imp.lea);
    const ask = await lea.waitMessage(state.imp.lea, DEVICE, "who sees");
    const before = (await lea.messages(state.imp.lea, DEVICE)).length;
    await lea.replyTo(ask.id, "approve");
    for (let i = 0; i < 60 && (await lea.messages(state.imp.lea, DEVICE)).length <= before; i++) await lea.page.waitForTimeout(1500);
    await shot(lea, "forge-device-confirm", "Element Web: Lea's Impulse room: a change asked through the API waits for her own device; she replies approve and it runs", { settle: 3000 });
  },

  // stroma-16: the command center (its widgets: the Tree and Actions, the generic form), a form as a thread, the
  // generic widget.
  async center() {
    const lea = await person("lea");
    await lea.goRoom(state.cmd.lea);
    await lea.allowWidgets();
    await shot(lea, "center-lea", "Element Web: Lea's command center, the encrypted room with Stroma: the Tree and Actions widgets pinned above her conversation with Stroma", { settle: 4000 });
  },

  async form() {
    const lea = await person("lea");
    await lea.goRoom(state.cmd.lea);
    await lea.send("!create");
    let root = null;
    for (let i = 0; i < 20 && !root; i++) {
      root = await lea.client((c, rid) => c.getRoom(rid).getLiveTimeline().getEvents()
        .filter((e) => e.getSender() === c.getUserId() && e.getContent().body === "!create").pop()?.getId() || null, state.cmd.lea);
      if (!root) await lea.page.waitForTimeout(1000);
    }
    const wait = async (re) => {
      for (let i = 0; i < 60; i++) {
        const m = (await lea.threadMessages(state.cmd.lea, root, DEVICE)).filter((x) => new RegExp(re).test(x.body));
        if (m.length) return m[m.length - 1];
        await lea.page.waitForTimeout(1500);
      }
      throw new Error("form: no " + re);
    };
    await wait("^❓ kind");
    await lea.sendInThread(state.cmd.lea, root, "project");
    await wait("^❓ name");
    await lea.sendInThread(state.cmd.lea, root, "Launch plan");
    await wait("^📝").catch(() => null);
    await lea.openThread(state.cmd.lea, root);
    await shot(lea, "form-thread", "Element Web: Lea writes !create alone in her command center; Stroma asks what is missing in a thread, one question at a time, then the recap with its poll", { settle: 3000 });
    state.formRoot = root; save();
  },

  // stroma-18: the Actions widget, one screen per action of the socle (a space picked in the tree, a person among
  // the people of a space, the recap in words before the button). These two are shown, not run.
  async screens() {
    const lea = await person("lea");
    await lea.goRoom(state.cmd.lea);
    await lea.allowWidgets();
    // The Actions widget gets the width: Lea minimises the Tree and the E-mail widgets of her command center.
    for (const t of ["Tree", "E-mail"]) {
      await lea.page.locator(".mx_AppTile", { hasText: t }).getByRole("button", { name: /minimi[sz]e/i }).first().click({ timeout: 5000 }).catch(() => {});
    }
    await lea.page.waitForTimeout(2500);
    const frame = lea.page.frames().find((f) => /widgets\/action\//.test(f.url()));
    if (!frame) throw new Error("no Actions widget in Lea's command center");
    const open = async (action) => {
      // A screen replaces the list of actions: back to it first ("All actions").
      const back = frame.locator("button.back");
      if (await back.isVisible().catch(() => false)) { await back.click(); await lea.page.waitForTimeout(600); }
      await frame.locator('.item[data-action="' + action + '"]').first().click();
      await frame.locator("#form-title").waitFor({ timeout: 15000 });
      await lea.page.waitForTimeout(1200);
    };
    const row = (field, name) => frame.locator('[data-field="' + field + '"] .tree-row', { hasText: name }).first().click();
    await open("space.create");
    await frame.locator("#f-name").fill("Launch plan");
    await row("parent", "Website redesign");
    await lea.page.waitForTimeout(800);
    await frame.locator('[data-field="kind"] .choice').first().click().catch(() => {});
    await shot(lea, "screen-create", "Element Web: the Actions widget of Lea's command center, Create a space: the name, the place picked in the tree, the kind among those allowed there, and the sentence of what will happen", { settle: 2000 });
    await open("role.grant");
    await row("node", "Write copy");
    await lea.page.waitForTimeout(2500);
    await frame.locator('[data-field="user"] .person', { hasText: /dupont/i }).first().click().catch(() => {});
    await frame.locator('[data-field="role"] .choice[data-value="member"]').click().catch(() => {});
    await shot(lea, "screen-grant", "Element Web: the Actions widget, Give a role: Write copy picked in the tree, Ms Dupont among the people of Acme Studio, Member as a button, and the sentence of what will happen", { settle: 2000 });
  },

  async nesting() {
    const lea = await person("lea");
    await lea.goRoom("Write copy");
    await lea.allowWidgets();
    // Lea minimises the E-mail widget: the Tree gets the width (Element keeps her layout for the room).
    await lea.page.locator(".mx_AppTile", { hasText: "E-mail" }).getByRole("button", { name: /minimi[sz]e/i }).first().click().catch(() => {});
    await lea.page.waitForTimeout(1500);
    await lea.expandSpaces();
    await shot(lea, "nesting-element", "Element Web: Lea's space panel, the spaces of Acme Studio nested, and the Write copy room with the Tree widget");
    await cmd(lea, "!tree " + ids().acme, "Acme Studio");
    await shot(lea, "nesting-tree-command", "Element Web: Lea's command center, !tree: every space with its stable ID");
  },

  async permissions() {
    // stroma-16: the widgets of actions and capabilities live in each person's command center (no space in their URL:
    // the widget lists the spaces the person sees where the capability is enabled).
    const tom = await person("tom"), dupont = await person("dupont");
    await tom.goRoom(state.cmd.tom); await tom.allowWidgets();
    await shot(tom, "permissions-tom", "Element Web: Tom (member of Website redesign) in his command center: the E-mail widget lets him ask to send from the spaces he works in");
    await dupont.goRoom(state.cmd.dupont); await dupont.allowWidgets();
    await shot(dupont, "permissions-dupont", "Element Web: Ms Dupont (guest of Homepage) in her command center: the E-mail widget is read-only for her, with Request access");
  },

  async approval() {
    const tom = await person("tom"), lea = await person("lea");
    await cmd(tom, "mail.send node=" + ids().copy + ' to=contact@bakery.example subject="Your homepage" text="First draft is ready."',
              "approv|wait|held|owner");
    await shot(tom, "approval-tom-asks", "Element Web: Tom asks to send an e-mail (mail.send) from his command center; it waits for an owner");
    await lea.goRoom(state.imp.lea);
    // Stroma names the action by its label (stroma-18): "Send an e-mail".
    const ask = await lea.waitMessage(state.imp.lea, DEVICE, "e-mail|mail\\.send");
    await lea.page.waitForTimeout(3000);
    await shot(lea, "impulse-lea", "Element Web: Impulse, Lea's second room with Stroma: the approvals asked of her and her news (a role received), each request followed by its poll");
    await shot(lea, "approval-lea-asked", "Element Web: Lea's Impulse room: Stroma asks her to approve Tom's e-mail, by a reply or by the poll that follows");
    const before = (await lea.messages(state.imp.lea, DEVICE)).length;
    await lea.replyTo(ask.id, "approve");
    for (let i = 0; i < 60 && (await lea.messages(state.imp.lea, DEVICE)).length <= before; i++) await lea.page.waitForTimeout(1500);
    await shot(lea, "approval-lea-approved", "Element Web: Lea replies approve from her verified device; the e-mail leaves", { settle: 4000 });
    await tom.goRoom(state.imp.tom);
    await shot(tom, "approval-tom-done", "Element Web: Tom's Impulse room: told that it ran, approved by Lea", { settle: 4000 });
    await lea.goRoom("Write copy");
    await shot(lea, "actions-journal", "Element Web: the Write copy room: Stroma's journal lines (who, which action, the outcome, from which device)");
  },

  async mailpit() {
    const port = env.conf.STROMA_MAILPIT_LOCAL_PORT;
    const tunnel = spawn("ssh", ["-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-N", "-L",
                                  "127.0.0.1:" + port + ":127.0.0.1:" + port, env.conf.STROMA_BENCH_SSH], { stdio: "ignore" });
    try {
      await new Promise((r) => setTimeout(r, 4000));
      const lea = await person("lea");
      const mp = await lea.ctx.newPage();
      await mp.setViewportSize({ width: 1280, height: 760 });
      await mp.goto("http://127.0.0.1:" + port + "/");
      await mp.waitForTimeout(2500);
      await mp.getByText("Your homepage").first().click();
      await shot(null, "approval-mailpit", "Mailpit, the bench's mail catcher: the e-mail that left after Lea's approval",
                 { page: mp, client: "Chromium, Mailpit (bench)", settle: 3000 });
      await mp.close();
    } finally { tunnel.kill(); }
  },

  async moves() {
    const lea = await person("lea"), tom = await person("tom"), dupont = await person("dupont");
    // stroma-18: the move from the Actions widget's screen: Homepage picked in the tree, then its new place; the recap
    // says what will happen; Move runs it (POST /actions/space.move, as Lea).
    await lea.goRoom(state.cmd.lea);
    await lea.allowWidgets();
    await lea.page.waitForTimeout(2500);
    const frame = lea.page.frames().find((f) => /widgets\/action\//.test(f.url()));
    if (!frame) throw new Error("no Actions widget in Lea's command center");
    await frame.locator('.item[data-action="space.move"]').first().click();
    await frame.locator("#form-title").waitFor({ timeout: 15000 });
    await frame.locator('[data-field="node"] .tree-row', { hasText: "Homepage" }).first().click();
    await frame.locator('[data-field="to"] .tree-row', { hasText: "Online shop" }).first().click();
    await shot(lea, "screen-move", "Element Web: the Actions widget, Move a space: Homepage, then Online shop, picked in the tree; the sentence says what will happen before Move", { settle: 2000 });
    await frame.locator("#run").click();
    await frame.locator("#result").waitFor({ state: "visible", timeout: 60000 });
    await shot(lea, "screen-move-done", "Element Web: the Actions widget after Move: Stroma's sentence, the same as in the command center", { settle: 2000 });
    await lea.page.waitForTimeout(6000);
    await lea.goRoom("Write copy"); await lea.expandSpaces();
    await shot(lea, "moves-after-lea", "Element Web: Lea's space panel after the move: Homepage and Write copy now under Online shop, same rooms");
    await cmd(lea, "!tree " + ids().acme, "Online shop");
    await shot(lea, "moves-tree-after", "Element Web: !tree after the move: the same stable IDs");
    await tom.page.waitForTimeout(6000);
    await tom.goRoom(await tom.roomId("Write copy", true)); await tom.expandSpaces();
    await shot(tom, "moves-after-tom", "Element Web: Tom after the move: his role came from Website redesign; Stroma removed him from Write copy, and Homepage left his space panel", { settle: 3000 });
    await dupont.joinInvites(1); await dupont.goRoom("Write copy"); await dupont.expandSpaces();
    await shot(dupont, "moves-after-dupont", "Element Web: Ms Dupont after the move: her role was given on Homepage itself, she keeps it");
  },

  async flows() {
    const lea = await person("lea");
    await cmd(lea, "!flows", "reconcile|news|flow");
    await shot(lea, "flows-command", "Element Web: Lea's command center, !flows: what Stroma does by itself, each flow with when it runs");
    await cmd(lea, "!people " + ids().redesign, "In |Nobody");
    await shot(lea, "people-command", "Element Web: Lea's command center, !people: who is in Website redesign, by their names");
  },

  async agents() {
    const tom = await person("tom");
    const agent = await new Agent(env).register();
    // Tom's delegation to Claude. In Element it cannot be typed: a text command has no way to write a list of
    // strings (quotes are taken as grouping, actions is an array). So it is asked through the API, from a session the
    // homeserver alone vouches for (an agent's set-up page would do the same), and it waits for Tom's own device:
    // Stroma asks him in his command center, he approves there (README, section 9).
    const s = await signIn(env, "tom");
    const skip = (await tom.messages(state.imp.tom, DEVICE)).length;
    try {
      const asked = await s.call("delegation.grant", { agent: env.user("claude"), node: ids().redesign,
        actions: ["tickets.*", "space.create"], duration: "8h", note: "Homepage work" });
      console.log("delegation.grant through the API:", JSON.stringify(asked).slice(0, 200));
    } finally { await s.close(); }
    await tom.goRoom(state.imp.tom);
    const ask = await tom.waitMessage(state.imp.tom, DEVICE, "act for you", 90000, skip);
    await shot(tom, "agents-delegate-ask", "Element Web: Tom's Impulse room: his delegation to Claude, asked through the API, waits for his own device");
    const before = (await tom.messages(state.imp.tom, DEVICE)).length;
    await tom.replyTo(ask.id, "approve");
    for (let i = 0; i < 60 && (await tom.messages(state.imp.tom, DEVICE)).length <= before; i++) await tom.page.waitForTimeout(1500);
    await shot(tom, "agents-delegate", "Element Web: Tom approves from his verified device: Claude may call tickets.* and space.create on Website redesign for 8 hours", { settle: 3000 });

    await agent.start();
    const tools = await agent.tools();
    const opened = await agent.call("tickets_open", { node: ids().redesign, title: "Draft the homepage copy" });
    console.log("agent tools", tools.join(","), "| tickets_open", JSON.stringify(opened.out || opened.raw).slice(0, 400));
    const ticket = opened.out?.output?.ticket || opened.out?.ticket || null;
    const node = typeof ticket === "string" ? ticket : ticket?.id || ticket?.key;
    const held = await agent.call("call_action", { action: "space.hydrate", input: { node } });
    const refused = await agent.call("call_action", { action: "role.grant", input: { node: ids().redesign, user: env.user("claude"), role: "owner" } });
    console.log("call_action space.hydrate", JSON.stringify(held.out || held.raw).slice(0, 300));
    console.log("call_action role.grant owner", JSON.stringify(refused.out || refused.raw).slice(0, 300));
    state.agent = { tools, opened: opened.out, held: held.out, refused: refused.out }; save();
    const ask2 = await tom.waitMessage(state.imp.tom, DEVICE, "Open a space's room", 90000, skip);
    await tom.goRoom(state.imp.tom);
    await shot(tom, "agents-held", "Element Web: Claude asked an action Tom did not delegate (open the task's room): it waits for Tom, in his Impulse room");
    await tom.replyTo(ask2.id, "approve");
    await tom.page.waitForTimeout(8000);
    await tom.joinInvites(2);
    await tom.goRoom("Draft the homepage copy").catch(() => tom.goRoom(state.cmd.tom));
    await tom.allowWidgets();
    await shot(tom, "agents-room", "Element Web: the task Claude opened for Tom (in the Tree widget, under Website redesign); its room exists once Tom approved", { settle: 3000 });
  },

  async anyclient() {
    const tom = await person("tom");
    await tom.goRoom(state.cmd.tom);
    await tom.page.setViewportSize({ width: 390, height: 844 });
    await shot(tom, "anyclient-narrow", "Element Web in a 390 px wide window: Tom's command center", { settle: 3000 });
    await tom.page.setViewportSize(tom.viewport);
  },
};

const order = Object.keys(steps);
const from = order.indexOf(opt("--from") || order[0]);
const until = order.indexOf(opt("--until") || order[order.length - 1]);
let failed = null;
try {
  for (const s of order.slice(from, until + 1)) { console.log("== step", s); await steps[s](); }
} catch (e) {
  failed = e;
  for (const p of Object.values(people)) await p.page.screenshot({ path: "/tmp/stroma-site-failed-" + p.user + ".png" }).catch(() => {});
} finally {
  for (const p of Object.values(people)) await p.close().catch(() => {});
}
// The setup's pictures (setup-run.sh, setup.mjs) are kept: their entries are merged, not replaced.
const capFile = path.join(OUT, "captures.json");
const prev = fs.existsSync(capFile) ? JSON.parse(fs.readFileSync(capFile, "utf8")).shots || {} : {};
const allShots = Object.assign({}, prev, shots);
fs.writeFileSync(capFile, JSON.stringify({ bench: env.domain, element: state.elementVersion,
  taken: Object.values(allShots).map((s) => s.at.slice(0, 10)).sort().pop() || null, agent: state.agent || null, ids: state.ids || null,
  shots: allShots }, null, 1));
if (failed) { console.error(failed); process.exit(1); }
