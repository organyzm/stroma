// SPDX-License-Identifier: AGPL-3.0-or-later
// The setup of an organisation in Element Web (stroma-17): Stroma installed with owners (Lea and Tom, [setup] owners of
// the bench's overlay), nothing else. Lea finds her command center and Impulse, accepts Stroma's verification request
// (the emojis on Stroma's page), answers the questionnaire in Impulse's thread (the name, then the kinds' poll), then
// approves the setup with its poll; Tom reads "Approved by". Every picture is a real screen of Element Web, merged into
// site/img/raw/captures.json. Run through setup-run.sh (bench lock, overlay, accounts, then the bench deployed again
// without the overlay).
import fs from "node:fs";
import path from "node:path";
import { loadEnv } from "./env.mjs";
import { Person } from "./element.mjs";

const env = loadEnv();
const OUT = process.env.STROMA_SITE_OUT || path.join(env.root, "site/img/raw");
fs.mkdirSync(OUT, { recursive: true });
const DEVICE = env.user("stroma_device");
const shots = {};
const report = { checks: [] };
// A known gap (docs/ECARTS.md) is reported as GAP and does not fail the run; it shows OK again once it is closed.
const check = (id, ok, what, gap) => {
  report.checks.push({ id, ok: !!ok, what, ...(!ok && gap ? { gap } : {}) });
  console.log((ok ? "OK  " : gap ? "GAP " : "FAIL") + " " + id + " " + what + (!ok && gap ? " -- known gap: " + gap : ""));
};
let version = "";

async function shot(p, name, screen, opts = {}) {
  const page = opts.page || p.page;
  if (!opts.page) { const vp = page.viewportSize(); await page.mouse.move(Math.round(vp.width * 0.6), vp.height - 28); }
  await page.waitForTimeout(opts.settle ?? 1500);
  await page.screenshot({ path: path.join(OUT, name + ".png") });
  shots[name] = { account: p ? p.id : null, client: opts.client || "Element Web " + version, screen, at: new Date().toISOString() };
  console.log("shot", name, "|", screen);
}

/** Stroma's verification request, accepted in Element Web; the emojis compared on Stroma's page. */
async function acceptStromaVerification(p) {
  const pg = p.page;
  const toast = pg.locator(".mx_Toast_toast").filter({ hasText: /verif/i }).first();
  try {
    await toast.waitFor({ timeout: 120000 });
  } catch {
    return false;
  }
  await shot(p, "setup-verify-request", "Element Web: Stroma asks Lea to verify it (a verification request from Stroma's device, at the first start)");
  await toast.getByRole("button", { name: /^(Verify|Accept|Start|Continue)/ }).first().click();
  await pg.getByRole("button", { name: "Verify by emoji" }).click({ timeout: 25000 }).catch(() => {});
  await pg.locator(".mx_VerificationShowSas_emojiSas_block, .mx_VerificationShowSas").first().waitFor({ timeout: 90000 })
    .catch(async (e) => { await pg.screenshot({ path: "/tmp/stroma-setup-verify-failed.png" }).catch(() => {}); throw e; });
  const vp = await p.ctx.newPage();
  await vp.setViewportSize({ width: 1100, height: 760 });
  await vp.goto(env.verify);
  const match = vp.locator("section", { hasText: p.id }).locator("button.ok").first();
  for (let i = 0; i < 30 && !(await match.count()); i++) { await vp.waitForTimeout(2000); await vp.reload(); }
  await shot(p, "setup-verify-emojis", "Element Web: the emojis of Stroma's verification request, the same as on Stroma's page");
  await match.click();
  await pg.getByRole("button", { name: "They match" }).click();
  await pg.getByRole("button", { name: /Got it|Done|OK/ }).first().click({ timeout: 60000 }).catch(() => {});
  await vp.close();
  return true;
}

async function pollIn(p, roomId, prefix, timeout = 120000) {
  const t0 = Date.now();
  while (Date.now() - t0 < timeout) {
    const polls = await p.client((c, [rid, who]) => (c.getRoom(rid)?.getLiveTimeline().getEvents() || [])
      .filter((e) => e.getSender() === who && /poll\.start$/.test(e.getType()))
      .map((e) => ({ id: e.getId(), answers: (e.getContent()["org.matrix.msc3381.poll.start"]?.answers || []).map((a) => a.id) })),
      [roomId, DEVICE]);
    const hit = polls.reverse().find((x) => x.answers.some((a) => a.startsWith(prefix)));
    if (hit) return hit;
    await p.page.waitForTimeout(1500);
  }
  throw new Error(p.user + ": no poll " + prefix);
}

let failed = null;
const people = [];
try {
  version = (await fetch(env.element + "/version").then((r) => r.text())).trim();
  const lea = await new Person(env, "lea").open(); people.push(lea);
  const tom = await new Person(env, "tom").open(); people.push(tom);
  const cmd = await lea.waitRoomFrom(DEVICE, "Command center", 300000);
  const imp = await lea.waitRoomFrom(DEVICE, "Impulse", 300000);
  const timp = await tom.waitRoomFrom(DEVICE, "Impulse", 300000);
  check("U1", cmd && imp && timp, "each owner named at installation has a command center and Impulse, without any role");
  await lea.goRoom(imp);
  const welcome = await lea.waitMessage(imp, DEVICE, "Welcome", 120000);
  check("U2", /owners of this organisation/.test(welcome.body), "Impulse opens with the setup's welcome, in plain sentences");
  await shot(lea, "setup-impulse-welcome", "Element Web: Lea's Impulse at the first start: Stroma's welcome, its thread is the questionnaire");
  const verified = await acceptStromaVerification(lea).catch((e) => { console.log("verification by Stroma's request:", e.message); return false; });
  check("U3", verified, "Stroma's own verification request shows in Element Web, accepted there, emojis confirmed on Stroma's page",
    "Stroma's own request does not reach the emojis yet (docs/ECARTS.md, D210, D216); Lea starts the verification herself");
  if (!verified) {
    // Lea starts it herself; a request of Stroma still pending cancels both once (the Matrix rule): again.
    try { await lea.verifyStroma(cmd, env.verify); } catch (e) {
      console.log("verification started by Lea, again:", e.message);
      await lea.page.waitForTimeout(20000);
      await lea.verifyStroma(cmd, env.verify);
    }
  }
  await lea.goRoom(imp);
  await lea.openThread(imp, welcome.id);
  const q = await lea.threadMessages(imp, welcome.id, DEVICE);
  check("U4", q.some((m) => /What you and your members will be able to do/.test(m.body)) && q.some((m) => /name/.test(m.body)),
    "the thread lists the actions by category, then asks the organisation's name");
  await shot(lea, "setup-questionnaire", "Element Web: the questionnaire in Impulse's thread: the actions for information, then the name of the organisation");
  await lea.sendInThread(imp, welcome.id, "Acme Studio");
  let kinds = null, proposed = null;
  for (let i = 0; i < 60 && !kinds && !proposed; i++) {
    await lea.page.waitForTimeout(1500);
    kinds = (await lea.threadMessages(imp, welcome.id, DEVICE)).find((m) => m.answers.some((a) => a.endsWith("|organyzm")));
    if (!kinds) proposed = (await lea.messages(imp, DEVICE)).find((m) => /proposes to set up/.test(m.body));
  }
  // The bench's model defines its own kinds: then Stroma does not ask them (kinds "model").
  check("U5", kinds || proposed, "the kinds come as a poll with their hierarchy, or from the model when it defines them (no question)");
  if (kinds) {
    await lea.openThread(imp, welcome.id);
    await shot(lea, "setup-kinds-poll", "Element Web: the kinds of spaces proposed as a poll, each with its hierarchy");
    await lea.vote(imp, kinds.id, kinds.answers.find((a) => a.endsWith("|organyzm")));
  }
  const ask = await lea.waitMessage(imp, DEVICE, "proposes to set up", 120000);
  check("U6", /Acme Studio/.test(ask.body), "the last answer proposes the setup: Lea's Impulse asks her approval, with its summary");
  await lea.goRoom(imp);
  await shot(lea, "setup-approval-asked", "Element Web: Lea's Impulse: the setup proposed, summary and poll Approve / Reject");
  await tom.goRoom(timp);
  const task = await tom.waitMessage(timp, DEVICE, "proposes to set up", 120000);
  check("U7", task, "Tom, the other owner, is asked too");
  await shot(tom, "setup-approval-tom", "Element Web: Tom's Impulse: the same request; one owner is enough");
  await lea.goRoom(imp);
  const poll = await pollIn(lea, imp, "approve|");
  await lea.vote(imp, poll.id, poll.answers.find((a) => a.startsWith("approve|")));
  const done = await lea.waitMessage(imp, DEVICE, "Approved by", 180000);
  check("U8", /is set up/.test(done.body), "Lea approves with the poll: the setup runs");
  await shot(lea, "setup-approved-lea", "Element Web: Lea's Impulse: approved by her, the organisation is set up");
  await tom.goRoom(timp);
  const told = await tom.waitMessage(timp, DEVICE, "Approved by", 120000);
  check("U9", told.body.includes(lea.id), "Tom reads 'Approved by' Lea");
  const role = await tom.waitMessage(timp, DEVICE, "gave you the role owner", 120000).catch(() => null);
  check("U10", role, "Tom is an owner of the organisation (the setup's role.grant, told by the news flow)");
  await shot(tom, "setup-approved-tom", "Element Web: Tom's Impulse: 'Approved by' Lea, and his role of owner");
} catch (e) {
  failed = e;
  for (const p of people) await p.page.screenshot({ path: "/tmp/stroma-setup-failed-" + p.user + ".png" }).catch(() => {});
} finally {
  for (const p of people) await p.close().catch(() => {});
}
const file = path.join(OUT, "captures.json");
const all = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : { shots: {} };
all.shots = Object.assign(all.shots || {}, shots);
fs.writeFileSync(file, JSON.stringify(all, null, 1));
fs.writeFileSync("/tmp/stroma-setup-report.json", JSON.stringify(report, null, 1));
const ok = report.checks.filter((c) => c.ok).length;
const gaps = report.checks.filter((c) => c.gap).length;
console.log("RESUME SETUP: " + ok + "/" + report.checks.length + " ok" + (gaps ? ", " + gaps + " known gap(s)" : ""));
if (failed) { console.error(failed); process.exit(1); }
process.exit(ok + gaps === report.checks.length ? 0 : 1);
