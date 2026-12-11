// SPDX-License-Identifier: AGPL-3.0-or-later
// Element Web driven headless (playwright-core on the system's Chromium): one persistent profile per person, so each
// keeps one device (its keys, its verification) for the whole run.
import { chromium } from "playwright-core";
import fs from "node:fs";

const CHROMIUM = process.env.CHROMIUM || "/usr/bin/chromium";

export class Person {
  constructor(env, user, opts = {}) {
    this.env = env; this.user = user; this.id = env.user(user);
    this.profile = (process.env.STROMA_SITE_PROFILES || "/tmp/stroma-site-profiles") + "/" + user;
    this.viewport = opts.viewport || { width: 1600, height: 1000 };
  }

  async open() {
    fs.mkdirSync(this.profile, { recursive: true });
    this.ctx = await chromium.launchPersistentContext(this.profile, {
      executablePath: CHROMIUM, headless: true, viewport: this.viewport, deviceScaleFactor: 1,
      args: ["--no-sandbox"], locale: "en-GB", timezoneId: "Europe/Paris",
      httpCredentials: { username: "stroma", password: this.env.secrets.verify_code },
    });
    this.page = this.ctx.pages()[0] || await this.ctx.newPage();
    await this.page.goto(this.env.element + "/#/home");
    await this.page.waitForLoadState("domcontentloaded");
    // Element's session lock: a previous run's tab that did not close cleanly holds it; take the session back here.
    const lock = this.page.getByText("is open in another window");
    await lock.waitFor({ timeout: 8000 }).then(() => this.page.getByRole("button", { name: "Continue" }).click()).catch(() => {});
    await this.page.waitForSelector(".mx_MatrixChat, .mx_AuthPage, .mx_Welcome", { timeout: 60000 }).catch(async (e) => {
      await this.page.screenshot({ path: "/tmp/stroma-site-failed-" + this.user + ".png" }); throw e;
    });
    if (await this.page.locator(".mx_MatrixChat").count() === 0) await this.signIn();
    await this.page.waitForSelector(".mx_MatrixChat .mx_SpacePanel", { timeout: 90000 }).catch(async (e) => {
      await this.page.screenshot({ path: "/tmp/stroma-site-failed-" + this.user + ".png" }); throw e;
    });
    await this.page.waitForTimeout(3000);
    await this.dismissToasts();
    return this;
  }

  async signIn() {
    const p = this.page;
    await p.goto(this.env.element + "/#/login");
    await p.getByRole("button", { name: "Continue" }).click();
    await p.waitForURL(/\/\/auth\./, { timeout: 30000 });
    if (await p.locator("input[name=username]").count()) {
      await p.locator("input[name=username]").fill(this.user);
      await p.locator("input[name=password]").fill(this.env.secrets[this.user]);
      await p.locator("button[type=submit]").first().click();
    }
    await p.waitForURL(/consent|element\./, { timeout: 30000 });
    if (/consent/.test(p.url())) await p.getByRole("button", { name: "Continue" }).click();
    await p.waitForURL(/\/\/element\./, { timeout: 30000 });
  }

  async dismissToasts() {
    for (let i = 0; i < 6; i++) {
      const b = this.page.locator("button, .mx_AccessibleButton, [role=button]").filter({ hasText: /^(Not now|Dismiss|Later|Close|No thanks|Ok|OK|Got it)$/ });
      if (!(await b.count())) break;
      await b.first().click().catch(() => {});
      await this.page.waitForTimeout(500);
    }
  }

  async shot(file, opts = {}) {
    await this.page.waitForTimeout(opts.settle ?? 1500);
    await this.page.screenshot({ path: file, ...(opts.clip ? { clip: opts.clip } : {}) });
    return file;
  }

  /** Runs fn(client, arg) inside Element, with the person's own Matrix client (what Element's buttons call). */
  async client(fn, arg) {
    return this.page.evaluate(([src, a]) => (0, eval)("(" + src + ")")(window.mxMatrixClientPeg.get(), a), [fn.toString(), arg]);
  }

  /** Accepts the pending invitations (Stroma invites to the rooms of the spaces where the person has a role). */
  async joinInvites(rounds = 3) {
    for (let i = 0; i < rounds; i++) {
      const n = await this.client(async (c) => {
        const inv = c.getRooms().filter((r) => r.getMyMembership() === "invite");
        for (const r of inv) await c.joinRoom(r.roomId).catch(() => {});
        return inv.length;
      });
      if (!n && i) break;
      await this.page.waitForTimeout(3000);
    }
  }

  /** A direct message with someone, as Element's "Start chat" makes it (is_direct, m.direct). */
  async directMessage(userId) {
    return this.client(async (c, who) => {
      const { room_id } = await c.createRoom({ is_direct: true, invite: [who], preset: "trusted_private_chat" });
      const direct = c.getAccountData("m.direct")?.getContent() || {};
      direct[who] = [...(direct[who] || []), room_id];
      await c.setAccountData("m.direct", direct);
      return room_id;
    }, userId);
  }

  /** Waits for an invitation from someone and accepts it; the room ID. */
  async waitInviteFrom(userId, timeout = 90000) {
    const t0 = Date.now();
    while (Date.now() - t0 < timeout) {
      const id = await this.client(async (c, who) => {
        const me = c.getUserId();
        const r = c.getRooms().find((r) => ["invite", "join"].includes(r.getMyMembership())
          && (r.currentState.getMember(me)?.events?.member?.getSender() === who
              || (r.getMyMembership() === "join" && r.currentState.getMember(who)?.membership === "join")));
        if (r) { if (r.getMyMembership() === "invite") await c.joinRoom(r.roomId); return r.roomId; }
        return null;
      }, userId);
      if (id) return id;
      await this.page.waitForTimeout(2000);
    }
    throw new Error(this.user + ": no invitation from " + userId);
  }

  /**
   * Waits for a room of Stroma's device by its name (stroma-16: "Command center" and "Impulse", opened when the person
   * received a role) and joins it; the room ID.
   */
  async waitRoomFrom(userId, name, timeout = 120000) {
    const t0 = Date.now();
    while (Date.now() - t0 < timeout) {
      const id = await this.client(async (c, [who, n]) => {
        const me = c.getUserId();
        const r = c.getRooms().find((r) => ["invite", "join"].includes(r.getMyMembership()) && r.name === n
          && (r.currentState.getMember(me)?.events?.member?.getSender() === who
              || r.currentState.getMember(who)?.membership === "join"));
        if (r) { if (r.getMyMembership() === "invite") await c.joinRoom(r.roomId); return r.roomId; }
        return null;
      }, [userId, name]);
      if (id) return id;
      await this.page.waitForTimeout(2000);
    }
    throw new Error(this.user + ": no room " + name + " from " + userId);
  }

  /** Sends a message in the thread of root (a form's answer), with the person's own client. */
  async sendInThread(roomId, root, text) {
    return this.client((c, [rid, r, t]) => c.sendMessage(rid, r, { msgtype: "m.text", body: t }).then((x) => x.event_id),
                       [roomId, root, text]);
  }

  /** Stroma's messages (and polls) in the thread of root, oldest first: [{id, type, body}]. */
  async threadMessages(roomId, root, sender) {
    return this.client((c, [rid, r, who]) => {
      const room = c.getRoom(rid);
      const evs = [...(room?.getLiveTimeline().getEvents() || []), ...(room?.getThread(r)?.events || [])];
      const seen = new Set();
      return evs.filter((e) => e.getSender() === who && e.threadRootId === r && !seen.has(e.getId()) && seen.add(e.getId()))
        .map((e) => ({ id: e.getId(), type: e.getType(), body: e.getContent().body || e.getContent()["org.matrix.msc1767.text"] || "",
                       answers: (e.getContent()["org.matrix.msc3381.poll.start"]?.answers || []).map((a) => a.id) }));
    }, [roomId, root, sender]);
  }

  /** Answers a poll as Element's poll buttons do (an encrypted poll response). */
  async vote(roomId, pollId, answerId) {
    return this.client((c, [rid, p, a]) => c.sendEvent(rid, "org.matrix.msc3381.poll.response",
      { "org.matrix.msc3381.poll.response": { answers: [a] }, "m.relates_to": { rel_type: "m.reference", event_id: p } })
      .then((x) => x.event_id), [roomId, pollId, answerId]);
  }

  /** Opens the thread of root in Element's right panel. */
  async openThread(roomId, root) {
    await this.page.evaluate((h) => { window.location.hash = h; }, "#/room/" + roomId + "/" + root);
    await this.page.waitForTimeout(2000);
    const summary = this.page.locator('[data-event-id="' + root + '"] .mx_ThreadSummary').first();
    if (await summary.count()) await summary.click().catch(() => {});
    await this.page.waitForTimeout(2500);
  }

  /** The ID of a joined room by its name (names are unique in the scenario). */
  async roomId(name, anyMembership = false) {
    return this.client((c, [n, any]) => c.getRooms().find((r) => r.name === n && (any || r.getMyMembership() === "join"))?.roomId || null,
                       [name, anyMembership]);
  }

  /** Opens a room as a click in the room list would (Element's own router, no reload). */
  async goRoom(idOrName) {
    const id = idOrName.startsWith("!") ? idOrName : await this.roomId(idOrName);
    if (!id) throw new Error(this.user + ": no room " + idOrName);
    await this.page.evaluate((h) => { window.location.hash = h; }, "#/room/" + id);
    await this.page.waitForTimeout(2500);
    await this.widgetDialogs();
    await this.dismissToasts();
    await this.closeRightPanel();
    if (await this.page.locator(".mx_AppTile").count()) await this.allowWidgets();
    return id;
  }

  /** Messages of someone in a room (decrypted ones by their clear type), oldest first: [{id, body}]. */
  async messages(roomId, sender) {
    return this.client((c, [rid, who]) => (c.getRoom(rid)?.getLiveTimeline().getEvents() || [])
      .filter((e) => e.getSender() === who && e.getType() === "m.room.message")
      .map((e) => ({ id: e.getId(), body: e.getContent().body || "" })), [roomId, sender]);
  }

  /** Waits until someone's messages in a room hold a text (a regular expression's source), or a count grows. */
  async waitMessage(roomId, sender, re, timeout = 90000, skip = 0) {
    const t0 = Date.now(); const rx = new RegExp(re);
    while (Date.now() - t0 < timeout) {
      const m = (await this.messages(roomId, sender)).slice(skip).filter((x) => rx.test(x.body));
      if (m.length) return m[m.length - 1];
      await this.page.waitForTimeout(1500);
    }
    throw new Error(this.user + ": no message /" + re + "/ from " + sender);
  }

  /** Types a message in the open room's composer and sends it (Enter), as a person would. */
  async send(text) {
    const box = this.page.locator(".mx_BasicMessageComposer_input").last();
    await box.click();
    await this.page.keyboard.insertText(text);
    await this.page.waitForTimeout(400);
    await this.page.keyboard.press("Enter");
    await this.page.waitForTimeout(1000);
  }

  /** Replies to a message (hover, Reply, then the text): how an approval is given in Element. */
  async replyTo(eventId, text) {
    const tile = this.page.locator('[data-event-id="' + eventId + '"]').first();
    await tile.scrollIntoViewIfNeeded();
    await tile.hover();
    await tile.getByRole("button", { name: "Reply", exact: true }).first().click();
    await this.send(text);
  }

  /** Expands every space of the space panel (the tree Element draws from m.space.child). */
  async expandSpaces() {
    for (let i = 0; i < 12; i++) {
      const t = this.page.locator(".mx_SpacePanel_toggleCollapse[aria-label=Expand], .mx_SpaceButton_toggleCollapse[aria-label=Expand]");
      if (!(await t.count())) break;
      await t.first().click().catch(() => {});
      await this.page.waitForTimeout(400);
    }
  }

  /**
   * Opens the widgets of the open room as a person does the first time: "Continue" on each widget, then Element's own
   * questions (let the widget verify your identity, its permissions), each remembered.
   */
  async allowWidgets(rounds = 14) {
    const pg = this.page;
    let idle = 0;
    for (let i = 0; i < rounds && idle < 4; i++) {
      let acted = await this.widgetDialogs();
      const cont = pg.locator(".mx_AppTile").getByRole("button", { name: "Continue", exact: true });
      if (await cont.count()) { await cont.first().click(); acted = true; }
      idle = acted ? 0 : idle + 1;
      await pg.waitForTimeout(2000);
    }
    // Until every widget has signed in (its OpenID token checked by Stroma).
    for (let i = 0; i < 20; i++) {
      let waiting = false;
      for (const f of pg.frames()) {
        if (f === pg.mainFrame()) continue;
        const t = await f.locator("body").innerText({ timeout: 2000 }).catch(() => "");
        if (/Signing in/i.test(t)) waiting = true;
      }
      if (!waiting) break;
      await this.widgetDialogs();
      await pg.waitForTimeout(1500);
    }
    await pg.waitForTimeout(1500);
  }

  /** Element's questions about a widget (verify your identity, permissions): remembered, then accepted. */
  async widgetDialogs() {
    const dlg = this.page.locator(".mx_Dialog").filter({ hasText: /widget/i });
    if (!(await dlg.count())) return false;
    const toggles = dlg.locator("input[type=checkbox], [role=switch]");
    for (let k = 0; k < await toggles.count(); k++) {
      const t = toggles.nth(k);
      const on = await t.evaluate((el) => el.checked || el.getAttribute("aria-checked") === "true").catch(() => false);
      if (!on) await t.click({ force: true }).catch(() => {});
    }
    const ok = dlg.getByRole("button", { name: /^(Continue|Approve|Allow|Accept)$/ });
    if (await ok.count()) { await ok.first().click(); return true; }
    return false;
  }

  /** Closes Element's right panel (a profile or the member list left open). */
  async closeRightPanel() {
    const x = this.page.locator(".mx_RightPanel").getByRole("button", { name: "Close" });
    if (await x.count()) await x.first().click().catch(() => {});
  }

  /**
   * Verifies Stroma by emojis: Element on one side (the member Stroma of the command center, Verify), Stroma's
   * verification page on the other (served by Stroma over HTTPS, a code of the Stroma host). onEmojis(page, vpage)
   * runs while both show the emojis, before anyone confirms.
   */
  async verifyStroma(roomId, verifyUrl, onEmojis) {
    const pg = this.page;
    await this.goRoom(roomId);
    await pg.locator(".mx_EventTile .mx_BaseAvatar").first().click();
    await pg.getByRole("button", { name: /^Verify/ }).first().click();
    await pg.getByRole("button", { name: "Start Verification" }).click();
    await pg.getByRole("button", { name: "Verify by emoji" }).click({ timeout: 60000 });
    await pg.locator(".mx_VerificationShowSas_emojiSas_block, .mx_VerificationShowSas").first().waitFor({ timeout: 60000 });
    const vp = await this.ctx.newPage();
    await vp.setViewportSize({ width: 1100, height: 760 });
    await vp.goto(verifyUrl);
    const match = vp.locator("section", { hasText: this.id }).locator("button.ok").first();
    for (let i = 0; i < 30 && !(await match.count()); i++) { await vp.waitForTimeout(2000); await vp.reload(); }
    if (onEmojis) await onEmojis(pg, vp);
    await match.click();
    await pg.getByRole("button", { name: "They match" }).click();
    await pg.getByRole("button", { name: /Got it|Done|OK/ }).first().click({ timeout: 60000 }).catch(() => {});
    await vp.waitForTimeout(1500);
    const pageText = await vp.locator("body").innerText();
    await vp.close();
    return pageText;
  }

  async close() { await this.ctx?.close(); }
}
