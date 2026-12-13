// SPDX-License-Identifier: AGPL-3.0-or-later
// REQUESTS and APPROVAL series, encrypted part (stroma-05, stroma-06): a Matrix client with end-to-end encryption
// (matrix-js-sdk with its Rust crypto, the code Element Web runs) acting as the test accounts against the bench.
// Started by requests.py / approval.py / capabilities.py in a node container (host network); prints one JSON line per check, then
// {"facts": …}. PLAN.mode: "requests" (Bob, Carla, Dan) or "approval" (Alice, Bob, Eve); "device": one person's device
// driven step by step by a developer's series (deviceScenario).
// Inputs (environment): DOMAIN, RUN, VERIFY_CODE, PASSWORD_<USER>, PLAN (JSON from the series: rooms, nodes),
// STATE (directory kept between runs, root only: the recovery keys of the test accounts' identities).
import * as fs from "node:fs";
import * as sdk from "matrix-js-sdk";
import { CryptoEvent, VerificationPhase, VerifierEvent } from "matrix-js-sdk/lib/crypto-api/index.js";
import { decodeRecoveryKey } from "matrix-js-sdk/lib/crypto-api/recovery-key.js";
import { logger } from "matrix-js-sdk/lib/logger.js";

logger.setLevel("silent");
for (const k of ["debug", "info", "log", "warn"]) console[k] = () => {};
const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const DOMAIN = process.env.DOMAIN;
const HS = "https://matrix." + DOMAIN;
const PAGE = "https://stroma." + DOMAIN + "/_stroma/verify";
const RUN = process.env.RUN;
const PLAN = JSON.parse(process.env.PLAN);
const NS = PLAN.ns;
const DEVICE = process.env.DEVICE || "@stroma_device:" + DOMAIN;
const KEYS = (process.env.STATE || "/state") + "/identities.json";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const facts = {};

function check(code, label, ok, detail) {
  out({ code, label, ok: !!ok, detail: ok ? "" : JSON.stringify(detail ?? null).slice(0, 400) });
  return !!ok;
}
async function until(fn, what, ms = 60000, step = 500) {
  for (let t = 0; t < ms; t += step) {
    const v = await fn();
    if (v) return v;
    await sleep(step);
  }
  throw new Error("timeout: " + what);
}
function loadKeys() {
  try { return JSON.parse(fs.readFileSync(KEYS, "utf8")); } catch { return {}; }
}
function saveKeys(k) {
  fs.writeFileSync(KEYS, JSON.stringify(k, null, 1), { mode: 0o600 });
}
async function page(path, method = "GET", body) {
  const auth = "Basic " + Buffer.from("stroma:" + process.env.VERIFY_CODE).toString("base64");
  const r = await fetch(PAGE + path, { method, headers: { authorization: auth, accept: "application/json",
    ...(body ? { "content-type": "application/json" } : {}) }, body: body ? JSON.stringify(body) : undefined });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text };
}

const clients = [];
const generatedKeys = {}; // a secret storage key being created, before it is saved
async function login(user, label) {
  const r = await fetch(HS + "/_matrix/client/v3/login", { method: "POST", headers: { "content-type": "application/json" },
    body: JSON.stringify({ type: "m.login.password", identifier: { type: "m.id.user", user },
      password: process.env["PASSWORD_" + user.toUpperCase()], initial_device_display_name: "stroma requests series " + label }) });
  const j = await r.json();
  if (!j.access_token) throw new Error("login " + user + ": " + JSON.stringify(j));
  const keys = loadKeys();
  const c = sdk.createClient({ baseUrl: HS, userId: j.user_id, accessToken: j.access_token, deviceId: j.device_id,
    cryptoCallbacks: { getSecretStorageKey: async ({ keys: ks }) => {
      const fresh = generatedKeys[user];
      if (fresh) return [Object.keys(ks)[0], fresh.privateKey];
      const saved = loadKeys()[user];
      if (!saved) return null;
      const id = Object.keys(ks).find((k) => k === saved.keyId) ?? Object.keys(ks)[0];
      return [id, decodeRecoveryKey(saved.recoveryKey)];
    } } });
  await c.initRustCrypto({ useIndexedDB: false });
  const ready = new Promise((res) => c.on(sdk.ClientEvent.Sync, (s) => s === "PREPARED" && res()));
  await c.startClient({ initialSyncLimit: 10 });
  await ready;
  c._label = label;
  clients.push(c);
  return c;
}

// The identity of a test account: created once (recovery key kept in STATE), loaded from secret storage on
// every new device after that; reset = a new identity (the bench allowed it beforehand through the admin API).
// requests.py allows the reset (Synapse's MAS API, not reachable from here) when asked on stdout.
async function allowReset(user) {
  const flag = (process.env.STATE || "/state") + "/allow-" + user + ".ok";
  try { fs.unlinkSync(flag); } catch {}
  out({ need: "allow_reset", user });
  await until(() => fs.existsSync(flag), "reset allowed for " + user, 60000);
  fs.unlinkSync(flag);
}

async function identity(c, user, { reset = false } = {}) {
  const crypto = c.getCrypto();
  const keys = loadKeys();
  const hasServerKeys = await crypto.userHasCrossSigningKeys(c.getUserId(), true);
  if (reset || !keys[user] || !hasServerKeys) {
    if (hasServerKeys) await allowReset(user);
    // A new secret storage key first (kept in memory until saved), then a new identity stored under it.
    let generated;
    await crypto.bootstrapSecretStorage({ setupNewSecretStorage: true,
      createSecretStorageKey: async () => (generatedKeys[user] = generated = await crypto.createRecoveryKeyFromPassphrase()) });
    const keyId = await c.secretStorage.getDefaultKeyId();
    keys[user] = { keyId, recoveryKey: generated.encodedPrivateKey, at: new Date().toISOString() };
    saveKeys(keys); // the server's default key is this one from now on
    await crypto.bootstrapCrossSigning({ setupNewCrossSigning: true,
      authUploadDeviceSigningKeys: async (makeRequest) => { await makeRequest(null); } });
    delete generatedKeys[user];
  } else {
    try {
      await crypto.bootstrapCrossSigning({ authUploadDeviceSigningKeys: async (makeRequest) => { await makeRequest(null); } });
    } catch (e) {
      // The kept recovery key no longer opens the secret storage (an earlier run stopped half-way): start again.
      return identity(c, user, { reset: true });
    }
  }
  const status = await crypto.getCrossSigningStatus();
  const mk = (await crypto.getCrossSigningKeyId()) ?? null;
  return { ready: status.publicKeysOnDevice && status.privateKeysCachedLocally.selfSigningKey, masterKey: mk };
}

async function join(c, roomId) {
  await until(async () => { try { await c.joinRoom(roomId); return true; } catch { return false; } }, "join " + roomId, 30000, 1000);
  await until(() => c.getRoom(roomId)?.hasEncryptionStateEvent(), "encryption state " + roomId, 30000);
}

// The rooms Stroma's device invited the person to (her command center and Impulse, stroma-16): joined.
async function joinStromaInvites(c) {
  for (const room of c.getRooms()) {
    if (room.getMyMembership() !== "invite") continue;
    const inviter = room.getMember(c.getUserId())?.events?.member?.getSender();
    if (inviter === DEVICE) { try { await c.joinRoom(room.roomId); } catch {} }
  }
}
// Every event of the rooms (the main timeline and the threads, stroma-16: a form's answers are in its thread).
function eventsOf(room) {
  const all = [...room.getLiveTimeline().getEvents()];
  for (const t of room.getThreads?.() ?? []) all.push(...(t.liveTimeline?.getEvents?.() ?? t.events ?? []));
  return all;
}
// Waits for Stroma's answer to a request (by request ID: the event ID, or the structured ID), in the room given first,
// then in any room of the person (a decision answered in Impulse, stroma-16).
async function answer(c, roomId, requestId, ms = 60000) {
  return until(async () => {
    const rooms = [c.getRoom(roomId), ...c.getRooms().filter((r) => r.roomId !== roomId)].filter(Boolean);
    for (const room of rooms) {
      for (const ev of eventsOf(room)) {
        if (ev.getSender() !== DEVICE) continue;
        await c.decryptEventIfNeeded(ev);
        const r = ev.getContent()?.[NS + ".response.v1"];
        if (r && r.request_id === requestId && !r.replay) return r;
      }
    }
    return null;
  }, "answer to " + requestId, ms);
}
async function answers(c, roomId, requestId) {
  const room = c.getRoom(roomId);
  const all = [];
  for (const ev of room.getLiveTimeline().getEvents()) {
    if (ev.getSender() !== DEVICE) continue;
    await c.decryptEventIfNeeded(ev);
    const r = ev.getContent()?.[NS + ".response.v1"];
    if (r && r.request_id === requestId) all.push(r);
  }
  return all;
}
async function ask(c, roomId, text, readerClient) {
  const { event_id } = await c.sendMessage(roomId, { msgtype: "m.text", body: text });
  return { event_id, answer: await answer(readerClient ?? c, roomId, event_id) };
}
async function structured(c, roomId, key, body, text) {
  const { event_id } = await c.sendMessage(roomId, { msgtype: "m.text", body: text, [NS + key]: body });
  return event_id;
}

// SAS started by the person (as Element does), Stroma's emojis read on the verification page.
async function sas(c, roomId, opts = {}) {
  // Stroma's emojis never shown (an encrypted event of the verification this device could not read): once more.
  for (let attempt = 1; ; attempt++) {
    const r = await sasOnce(c, roomId, opts);
    if (r || attempt >= 2) return r ?? { result: "no emojis from Stroma" };
    await sleep(5000);
  }
}
async function sasOnce(c, roomId, { confirmOnPage = true, mismatchOnPage = false, waitMs = 0 } = {}) {
  const crypto = c.getCrypto();
  const req = await crypto.requestVerificationDM(DEVICE, roomId);
  await until(() => req.phase === VerificationPhase.Ready, "verification ready", 60000);
  const verifier = await req.startVerification("m.sas.v1");
  const shown = new Promise((r) => verifier.once(VerifierEvent.ShowSas, r));
  const done = verifier.verify().then(() => "ok", (e) => "cancelled: " + (e?.message ?? e));
  const s = await Promise.race([shown, sleep(75000).then(() => null)]);
  if (!s) {
    try { verifier.cancel(new Error("no emojis from Stroma")); } catch {}
    return null;
  }
  const mine = s.sas.emoji.map((e) => e[0]).join("");
  const flow = await until(async () => {
    const r = await page("/flows");
    return (r.json?.flows ?? []).find((f) => f.user === c.getUserId() && f.id === req.transactionId && f.state === "emojis");
  }, "emojis on the page", 60000, 1000);
  const theirs = flow.emojis.map((e) => e[0]).join("");
  const html = (await page("")).text;
  const res = { mine, theirs, same: mine === theirs, onPage: html.includes(flow.emojis[0][0]) };
  if (mismatchOnPage) {
    await s.confirm().catch(() => {});
    if (waitMs) await sleep(waitMs);
    res.page = await page("/flows/" + encodeURIComponent(flow.id) + "/mismatch", "POST");
  } else if (confirmOnPage && res.same) {
    res.page = await page("/flows/" + encodeURIComponent(flow.id) + "/confirm", "POST");
    await s.confirm();
  } else {
    await s.confirm();
    if (waitMs) await sleep(waitMs);
  }
  res.result = await Promise.race([done, sleep(30000).then(() => "pending")]);
  res.flow = flow.id;
  return res;
}

async function stromaSees(user) {
  return (await page("/identity?user=" + encodeURIComponent(user))).json ?? {};
}

const R = PLAN.rooms; // secure room per person
const websiteName = PLAN.website_name;
async function requestsScenario() {
  // ---- Bob: owner of the run's tree; verified by emojis on the page.
  const bob = await login("bob", "B1");
  const bobId = await identity(bob, "bob");
  check("Q2", "Bob's device B1 is cross-signed by his identity (kept between runs in the bench state)", bobId.ready, bobId);
  await join(bob, R.bob);
  const s = await sas(bob, R.bob);
  check("Q3", "Bob verifies Stroma by emojis: Stroma's emojis appear on /_stroma/verify (HTTPS), equal to Bob's, confirmed there",
    s.same && s.onPage && s.page?.status === 200 && s.result === "ok", s);
  const seen = await stromaSees(bob.getUserId());
  check("Q4", "after the emojis, Stroma's device holds Bob's identity as verified (signed with its user-signing key)",
    seen.verified === true && seen.record?.how === "sas", seen);

  const created = await ask(bob, R.bob, 'create project Homepage ' + RUN + ' under "' + websiteName + '"');
  facts.homepage = created.answer?.node; facts.homepage_call = created.answer?.call_id;
  check("Q5", "a request from Bob's verified device is executed (create project … under \"Website\", by name)",
    created.answer?.status === "done" && /~/.test(created.answer?.node ?? "") && created.answer?.call_id, created.answer);

  const id = "idem-" + RUN;
  const body = { id, action: "space.create", input: { name: "Idem " + RUN, kind: "project", parent: PLAN.website } };
  await structured(bob, R.bob, ".request.v1", body, "space.create Idem " + RUN);
  const first = await answer(bob, R.bob, id);
  await structured(bob, R.bob, ".request.v1", body, "space.create Idem " + RUN + " (again)");
  const second = await until(async () => (await answers(bob, R.bob, id)).find((a) => a.replay), "replayed answer", 60000);
  facts.idem_call = first?.call_id;
  check("Q6", "idempotence: the same request ID twice runs once; the second answer is the first one, marked replay",
    first?.status === "done" && second?.replay === true && second?.call_id === first?.call_id, { first, second });

  // ---- Bob's new device, not signed by his identity.
  const b2 = await login("bob", "B2");
  await until(() => b2.getRoom(R.bob)?.hasEncryptionStateEvent(), "B2 sees the room", 30000);
  const unsigned = await ask(b2, R.bob, "create project Unsigned " + RUN + ' under "' + websiteName + '"', bob);
  check("Q7", "the same request from a new device Bob did not verify is refused (device_unsigned)",
    unsigned.answer?.status === "refused" && unsigned.answer?.code === "device_unsigned", unsigned.answer);

  // ---- Bob's device B3: signed by his identity, but its key reaches Stroma only by an import.
  const b3 = await login("bob", "B3");
  await until(async () => {
    const m = await bob.getCrypto().getUserDeviceInfo([bob.getUserId()], true);
    return m.get(bob.getUserId())?.has(b3.getDeviceId());
  }, "B1 knows B3", 30000, 1000);
  await bob.getCrypto().crossSignDevice(b3.getDeviceId());
  await until(async () => (await bob.getCrypto().getDeviceVerificationStatus(bob.getUserId(), b3.getDeviceId()))?.crossSigningVerified,
    "B3 cross-signed", 30000);
  b3.getCrypto().globalBlacklistUnverifiedDevices = true; // B3 does not trust Stroma's device: its key is withheld
  await until(() => b3.getRoom(R.bob)?.hasEncryptionStateEvent(), "B3 sees the room", 30000);
  await sleep(3000);
  const { event_id: importedEv } = await b3.sendMessage(R.bob, { msgtype: "m.text", body: "create project Imported " + RUN + ' under "' + websiteName + '"' });
  await sleep(4000);
  const exported = JSON.parse(await b3.getCrypto().exportRoomKeysAsJson()).filter((k) => k.room_id === R.bob);
  const imp = await page("/room-keys", "POST", exported);
  const imported = await answer(bob, R.bob, importedEv, 120000);
  check("Q8", "a request whose key Stroma only got by import (signed device, key withheld, then imported on the page) is refused (key_imported)",
    imp.status === 200 && imported?.status === "refused" && imported?.code === "key_imported", { imp: imp.json, imported });

  // ---- stroma-16: a command that misses something opens its form, a thread of questions; a choice and the recap are
  // polls; a secret is typed on a one-time page, never in a message.
  const formRoot = (await bob.sendMessage(R.bob, { msgtype: "m.text", body: "rename " + PLAN.website })).event_id;
  const asked = await until(async () => (await threadOf(bob, R.bob, formRoot)).find((m) => /^❓ name/.test(m.content.body ?? "")), "Q18 question", 60000, 1000).catch(() => null);
  const renamed = "Website renamed " + RUN;
  if (asked) await inThread(bob, R.bob, formRoot, renamed);
  const confirmPoll = asked ? await until(async () => (await threadOf(bob, R.bob, formRoot))
    .find((m) => m.type === "org.matrix.msc3381.poll.start"), "Q18 recap poll", 60000, 1000).catch(() => null) : null;
  const recap = (await threadOf(bob, R.bob, formRoot)).find((m) => /^📝 (space.rename|Rename a space)/.test(m.content.body ?? ""));
  const voteId = confirmPoll ? await vote(bob, R.bob, confirmPoll.event_id, "form|" + formRoot + "|!confirm") : null;
  const ran = voteId ? await answer(bob, R.bob, voteId, 90000).catch(() => null) : null;
  facts.form_call = ran?.call_id;
  check("Q18", "!rename <space> without a name: Stroma asks it in a thread, then the recap with its poll; Bob answers in the thread and confirms by the poll (an encrypted poll response, checked by R3): renamed",
    asked && recap && new RegExp(renamed).test(recap.content.body) && ran?.status === "done",
    { asked: asked?.content?.body, recap: recap?.content?.body, ran });
  const SECRET = "smtp://bench:s3cr3t-" + RUN + "@mail.invalid";
  facts.secret_value = SECRET;
  const secRoot = (await bob.sendMessage(R.bob, { msgtype: "m.text", body: "account " + PLAN.root + " mail" })).event_id;
  const link = await until(async () => {
    const m = (await threadOf(bob, R.bob, secRoot)).find((x) => /one-time link/.test(x.content.body ?? ""));
    return m && (m.content.body.match(/https:\/\/\S+\/_stroma\/secret\/[0-9a-f]+/) || [])[0];
  }, "Q19 link", 60000, 1000).catch(() => null);
  const typedInThread = link ? await inThread(bob, R.bob, secRoot, "not here") : null;
  const pageGet = link ? await fetch(link).then((r) => r.status).catch((e) => String(e)) : null;
  const posted = link ? await fetch(link, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" },
    body: "value=" + encodeURIComponent(JSON.stringify({ smtp_url: SECRET })) }).then((r) => r.status).catch((e) => String(e)) : null;
  const again = link ? await fetch(link, { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" },
    body: "value=x" }).then((r) => r.status).catch((e) => String(e)) : null;
  const received = link ? await until(async () => (await threadOf(bob, R.bob, secRoot)).find((m) => /received from its page/.test(m.content.body ?? "")), "Q19 received", 60000, 1000).catch(() => null) : null;
  const secRecap = (await threadOf(bob, R.bob, secRoot)).find((m) => /^📝 (account.set|Set a shared account)/.test(m.content.body ?? ""));
  const secYes = secRecap ? await inThread(bob, R.bob, secRoot, "oui") : null;
  const secRan = secYes ? await answer(bob, R.bob, secYes, 90000).catch(() => null) : null;
  facts.secret_call = secRan?.call_id;
  const leaked = (await threadOf(bob, R.bob, secRoot)).some((m) => JSON.stringify(m.content).includes("s3cr3t"));
  check("Q19", "a secret (account of account.set) is never asked in a message: a one-time link to Stroma's page (200), taken once (then 410), confirmed in the thread, absent from every message; the confirmation runs the call",
    link && pageGet === 200 && posted === 200 && again === 410 && received && secRecap && /•••/.test(secRecap.content.body) && !leaked && secRan && typedInThread,
    { link: !!link, pageGet, posted, again, received: !!received, recap: secRecap?.content?.body, leaked, secRan });

  // ---- Dan: never verified by a human on the page (stroma-06: Dan, not Eve, whom the APPROVAL series keeps
  // vouched for as the bench's agent).
  const dan = await login("dan", "D1");
  await identity(dan, "dan");
  await join(dan, R.dan);
  await sleep(3000);
  const before = await ask(dan, R.dan, "create organization Dan " + RUN);
  const es = await sas(dan, R.dan, { confirmOnPage: false, waitMs: 8000 });
  await dan.sendMessage(R.dan, { msgtype: "m.text", body: "they match, ok" });
  await sleep(3000);
  const after = await ask(dan, R.dan, "create organization Dan " + RUN);
  const danSeen = await stromaSees(dan.getUserId());
  check("Q9", "Dan confirms the emojis on his side and says so through Matrix: nothing on the page, identity not verified, request refused",
    ["identity_unverified", "device_unsigned"].includes(before.answer?.code) && es.result !== "ok" && after.answer?.code === "identity_unverified" && danSeen.verified === false,
    { before: before.answer, es, after: after.answer, danSeen });
  const mismatch = await page("/flows/" + encodeURIComponent(es.flow) + "/mismatch", "POST");
  check("Q10", "the page's \"They don't match\" cancels the verification", mismatch.status === 200 || mismatch.status === 409, mismatch);

  // ---- Carla: vouched for by Bob, then refused by the model (no role), then her identity is reset.
  const carla = await login("carla", "C1");
  const carlaId = await identity(carla, "carla");
  await join(carla, R.carla);
  await sleep(3000);
  const beforeVouch = await ask(carla, R.carla, "tree");
  // Bob checked Carla's key out of band (here: the key her own client shows).
  const mk = carlaId.masterKey;
  const wrong = await structured(bob, R.bob, ".vouch.v1", { node: PLAN.root, user_id: carla.getUserId(), master_key: "A".repeat(43) }, "vouch (wrong key)");
  const wrongA = await answer(bob, R.bob, wrong);
  const vouch = await structured(bob, R.bob, ".vouch.v1", { node: PLAN.root, user_id: carla.getUserId(), master_key: mk }, "vouch for Carla");
  const vouchA = await answer(bob, R.bob, vouch);
  const carlaSeen = await stromaSees(carla.getUserId());
  facts.vouch_call = vouchA?.call_id; facts.carla_master_key = mk;
  check("Q11", "attestation: Bob (verified, owner) vouches for Carla's master key; a wrong key is refused; Stroma then holds Carla as verified",
    ["identity_unverified", "identity_changed", "device_unsigned"].includes(beforeVouch.answer?.code) && wrongA?.status === "failed"
      && vouchA?.status === "done" && carlaSeen.verified === true && carlaSeen.record?.how === "vouch"
      && carlaSeen.record?.by === bob.getUserId(),
    { beforeVouch: beforeVouch.answer, wrongA, vouchA, carlaSeen, carlaId });
  const noRight = await ask(carla, R.carla, "create project Carla " + RUN + " under " + PLAN.website);
  facts.no_right_call = noRight.answer?.call_id;
  check("Q12", "Carla, verified but without a role there, is refused by the model, with the reason",
    noRight.answer?.status === "failed" && noRight.answer?.code === "refused_by_model" && (noRight.answer?.reason ?? "").length > 10,
    noRight.answer);

  await identity(carla, "carla", { reset: true });
  await sleep(2000);
  const reset = await ask(carla, R.carla, "create project Reset " + RUN + " under " + PLAN.website);
  check("Q13", "Carla's identity reset: her next request is refused (identity_changed)",
    reset.answer?.status === "refused" && reset.answer?.code === "identity_changed", reset.answer);

  facts.bob = bob.getUserId();
}

// ---- APPROVAL series (stroma-06): Bob asks, Alice approves from her verified device, Eve (agent) is refused.
// A reply to one of Stroma's messages, as Element sends it (m.relates_to / m.in_reply_to).
// The reply goes to the room of the message it answers (Impulse for a solicitation, stroma-16).
async function reply(c, roomId, toEventId, text) {
  const where = c.getRooms().find((r) => r.findEventById?.(toEventId))?.roomId ?? roomId;
  const { event_id } = await c.sendMessage(where, { msgtype: "m.text", body: text,
    "m.relates_to": { "m.in_reply_to": { event_id: toEventId } } });
  return event_id;
}
// Stroma's message about a held call (EVENT_NS.approval.v1) of a kind: solicit, remind, notify; since stroma-16 in the
// person's Impulse room (joined when invited), any room of hers is looked at.
async function stromaAbout(c, roomId, callId, kind, ms = 90000) {
  return until(async () => {
    if (!callId) return null;
    await joinStromaInvites(c);
    for (const room of c.getRooms()) {
      for (const ev of room.getLiveTimeline().getEvents()) {
        if (ev.getSender() !== DEVICE) continue;
        await c.decryptEventIfNeeded(ev);
        const a = ev.getContent()?.[NS + ".approval.v1"];
        if (a && a.call_id === callId && a.kind === kind) return { event_id: ev.getId(), content: ev.getContent(), room: room.roomId };
      }
    }
    return null;
  }, kind + " about " + callId, ms, 1000);
}
// The poll that follows a solicitation in Impulse (answers approve|<call>, reject|<call>).
async function approvalPoll(c, callId, ms = 60000) {
  return until(async () => {
    for (const room of c.getRooms()) {
      for (const ev of room.getLiveTimeline().getEvents()) {
        if (ev.getSender() !== DEVICE) continue;
        await c.decryptEventIfNeeded(ev);
        const p = ev.getContent()?.["org.matrix.msc3381.poll.start"];
        if (p && (p.answers ?? []).some((a) => a.id === "approve|" + callId)) return { event_id: ev.getId(), room: room.roomId, poll: p };
      }
    }
    return null;
  }, "poll about " + callId, ms, 1000);
}
// Answers a poll as Element does (an encrypted poll response referencing it).
async function vote(c, roomId, pollId, answerId) {
  const { event_id } = await c.sendEvent(roomId, "org.matrix.msc3381.poll.response", {
    "org.matrix.msc3381.poll.response": { answers: [answerId] },
    "m.relates_to": { rel_type: "m.reference", event_id: pollId },
  });
  return event_id;
}
// A message in the thread of root (a form's answer), as Element sends it.
async function inThread(c, roomId, root, text) {
  const { event_id } = await c.sendMessage(roomId, { msgtype: "m.text", body: text,
    "m.relates_to": { rel_type: "m.thread", event_id: root, is_falling_back: true, "m.in_reply_to": { event_id: root } } });
  return event_id;
}
// Stroma's messages in the thread of root, decrypted (the newest last).
async function threadOf(c, roomId, root) {
  const room = c.getRoom(roomId);
  const out = [];
  for (const ev of room ? eventsOf(room) : []) {
    if (ev.getSender() !== DEVICE) continue;
    await c.decryptEventIfNeeded(ev);
    const content = ev.getContent() ?? {};
    const rel = content["m.relates_to"];
    if (rel?.rel_type === "m.thread" && rel.event_id === root) out.push({ event_id: ev.getId(), type: ev.getType(), content });
  }
  return out;
}
async function ensureVerified(c, roomId) {
  if ((await stromaSees(c.getUserId())).verified === true) return { already: true };
  return { already: false, sas: await sas(c, roomId) };
}
// The first message of a device signed a moment ago may be refused (device_unsigned): a harmless request until one passes
// (!help, a read every signed-in person may launch: reading a space is checked like any action since stroma-15, and an
// agent or a guest of another run would be refused there).
async function warm(c, roomId) {
  let last = null;
  for (let i = 0; i < 4; i++) {
    last = (await ask(c, roomId, "help")).answer;
    if (last?.status === "read") return last;
    await sleep(2000);
  }
  return last;
}

async function approvalScenario() {
  const alice = await login("alice", "A1");
  const aliceId = await identity(alice, "alice");
  await join(alice, R.alice);
  const av = await ensureVerified(alice, R.alice);
  const bob = await login("bob", "B1");
  await identity(bob, "bob");
  await join(bob, R.bob);
  const bv = await ensureVerified(bob, R.bob);
  const eve = await login("eve", "E1");
  const eveId = await identity(eve, "eve");
  await join(eve, R.eve);
  await sleep(3000);
  const warmA = await warm(alice, R.alice);
  const warmB = await warm(bob, R.bob);
  // Alice (verified owner) vouches for Eve's key: Eve passes rule R3, the core itself judges her decision.
  const vouch = await structured(alice, R.alice, ".vouch.v1", { node: PLAN.root, user_id: eve.getUserId(), master_key: eveId.masterKey }, "vouch for Eve");
  const vouchA = await answer(alice, R.alice, vouch);
  const warmE = await warm(eve, R.eve);
  const seenA = await stromaSees(alice.getUserId());
  const seenB = await stromaSees(bob.getUserId());
  const seenE = await stromaSees(eve.getUserId());
  check("P1", "set-up: Alice and Bob verified by Stroma (emojis), Eve (agent) vouched for by Alice: all three pass rule R3",
    aliceId.ready && seenA.verified === true && seenB.verified === true && vouchA?.status === "done" && seenE.verified === true
      && warmE?.status === "read",
    { av, bv, warmA, warmB, warmE, vouchA, a: seenA.record, b: seenB.record, e: seenE.record });

  // Bob (member) asks to archive Dupont from his verified device: held, waiting for Alice.
  const asked = await ask(bob, R.bob, "archive " + PLAN.dupont);
  const call = asked.answer?.call_id;
  facts.archive_call = call;
  check("P2", "Bob (member, verified device) asks to archive Dupont: held, \"needs an approval from Alice\" (her name, stroma-18)",
    asked.answer?.status === "held" && call && /approval from (Alice|@alice)/i.test(asked.answer?.reason ?? ""), asked.answer);
  const sol = await stromaAbout(alice, R.alice, call, "solicit").catch(() => null);
  facts.solicitation = sol?.event_id;
  check("P3", "Alice is asked in her Impulse room (not her command center, stroma-16), by Stroma's device: reply approve or reject",
    sol && sol.room !== R.alice && /approve or reject/.test(sol.content.body) && sol.content[NS + ".approval.v1"].requester === bob.getUserId(), sol?.content);

  // Eve, an agent with a verified identity, says yes: refused by the core.
  const eveYes = await structured(eve, R.eve, ".approval.v1", { call_id: call, decision: "approve" }, "oui");
  const eveA = await answer(eve, R.eve, eveYes);
  check("P4", "Eve (agent) answers yes: refused by the core with the reason (an agent never approves); the call still waits",
    eveA?.status === "failed" && eveA?.code === "denied" && /agent never approves/.test(eveA?.reason ?? ""), eveA);

  // A device of Alice she did not verify replies yes: refused by rule R3, no decision.
  const a2 = await login("alice", "A2");
  await until(() => a2.getRoom(R.alice)?.hasEncryptionStateEvent(), "A2 sees the room", 30000);
  await sleep(3000);
  const unv = await reply(a2, R.alice, sol?.event_id ?? "$none", "oui");
  const unvA = await answer(alice, R.alice, unv, 90000);
  check("P5", "a yes from a device of Alice she did not verify: refused (device_unsigned), no decision",
    unvA?.status === "refused" && unvA?.code === "device_unsigned", unvA);

  // Alice replies oui from her verified device: approved, then run.
  const yes = await reply(alice, R.alice, sol?.event_id ?? "$none", "oui");
  const yesA = await answer(alice, R.alice, yes, 90000);
  facts.decision_call = yesA?.call_id;
  check("P6", "Alice replies oui to Stroma's message from her verified device: approved, Dupont archived",
    yesA?.status === "done" && yesA?.output?.decision === "approve" && yesA?.output?.state === "done", yesA);
  const told = await stromaAbout(bob, R.bob, call, "notify", 90000).catch(() => null);
  check("P7", "Bob is told in his Impulse room: approved by Alice, done",
    told && /approved by /.test(told.content.body) && /done/.test(told.content.body), told?.content);

  // Reminder and expiry: space.rename waits with the same flow, delays of seconds on the bench.
  const renameId = "rename-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id: renameId, action: "space.rename", input: { node: PLAN.atelier, name: "Renamed " + RUN } }, "rename Atelier");
  const ren = await answer(bob, R.bob, renameId);
  facts.rename_call = ren?.call_id;
  const remind = await stromaAbout(alice, R.alice, ren?.call_id, "remind", 150000).catch(() => null);
  check("P8", "reminder: nobody decides on Bob's rename, Alice is reminded (remind_after: 48 h by default, seconds on the bench)",
    ren?.status === "held" && remind && /Reminder/.test(remind.content.body), { ren, remind: remind?.content });
  const expired = await stromaAbout(bob, R.bob, ren?.call_id, "notify", 200000).catch(() => null);
  const late = remind ? await reply(alice, R.alice, remind.event_id, "oui") : null;
  const lateA = late ? await answer(alice, R.alice, late, 60000) : null;
  check("P9", "expiry: at its deadline (expire_after: 7 days by default) the call expires, Bob is told, a late yes is refused",
    expired && /expired/.test(expired.content.body) && lateA?.status === "failed" && /expired/.test(lateA?.reason ?? ""),
    { expired: expired?.content, lateA });

  // The test flow bench/decides tries to approve: refused by the core; it then cancels the wait.
  const kindId = "kind-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id: kindId, action: "space.set_kind", input: { node: PLAN.kinds_node, kind: PLAN.other_kind } }, "set kind");
  const kd = await answer(bob, R.bob, kindId);
  facts.kind_call = kd?.call_id;
  const cancelled = await stromaAbout(bob, R.bob, kd?.call_id, "notify", 90000).catch(() => null);
  check("P10", "a test flow that tries to approve (bench/decides): refused by the core, the flow then cancels the wait, Bob is told",
    kd?.status === "held" && cancelled && /cancelled/.test(cancelled.content.body), { kd, cancelled: cancelled?.content });

  // Alice, who holds manage, archives from her device: no wait.
  const direct = await ask(alice, R.alice, "archive " + PLAN.direct);
  check("P11", "Alice (already manage) archives from her device: done at once, nobody asked",
    direct.answer?.status === "done", direct.answer);

  // stroma-16: a decision is also the answer to the poll that follows the request in Impulse.
  const pollAsk = await ask(bob, R.bob, "archive " + PLAN.kinds_node);
  const pollCall = pollAsk.answer?.call_id;
  facts.poll_call = pollCall;
  const poll = pollCall ? await approvalPoll(alice, pollCall, 90000).catch(() => null) : null;
  const voted = poll ? await vote(alice, poll.room, poll.event_id, "approve|" + pollCall) : null;
  const votedA = voted ? await answer(alice, poll.room, voted, 90000).catch(() => null) : null;
  check("P17", "Impulse: Bob's request comes with a poll (approve / reject); Alice answers it from her verified device (an encrypted poll response, rule R3): approved, done",
    pollAsk.answer?.status === "held" && poll && votedA?.status === "done" && votedA?.output?.decision === "approve" && votedA?.output?.state === "done",
    { ask: pollAsk.answer, poll: poll?.poll?.answers, votedA });

}

// ---- CAPABILITIES series (stroma-07): Bob asks mail.send from his verified device, Alice approves, the e-mail leaves once.
async function capabilitiesScenario() {
  const alice = await login("alice", "A1");
  await identity(alice, "alice");
  await join(alice, R.alice);
  const av = await ensureVerified(alice, R.alice);
  const bob = await login("bob", "B1");
  await identity(bob, "bob");
  await join(bob, R.bob);
  const bv = await ensureVerified(bob, R.bob);
  await sleep(3000);
  const warmA = await warm(alice, R.alice);
  const warmB = await warm(bob, R.bob);
  check("C5", "set-up: Alice and Bob verified by Stroma, both pass rule R3 in their encrypted command rooms",
    warmA?.status === "read" && warmB?.status === "read", { av, bv, warmA, warmB });

  // Bob (member) asks to send an e-mail on Dupont: held for someone who holds manage (the manifest's approval).
  const id = "mail-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id, action: "mail.send",
    input: { node: PLAN.dupont, to: PLAN.to, subject: PLAN.subject, text: "Sent by the CAPABILITIES series." } }, "mail.send");
  const asked = await answer(bob, R.bob, id);
  const call = asked?.call_id;
  facts.mail_call = call;
  const sol = await stromaAbout(alice, R.alice, call, "solicit").catch(() => null);
  check("C6", "Bob (member, verified device) asks mail.send on Dupont: held by the manifest's approval (by manage), Alice asked",
    asked?.status === "held" && call && sol && sol.content[NS + ".approval.v1"].action === "mail.send", { asked, sol: sol?.content });

  // Alice approves from her verified device: the capability is called, once.
  const yes = await reply(alice, R.alice, sol?.event_id ?? "$none", "oui");
  const yesA = await answer(alice, R.alice, yes, 90000);
  facts.decision_call = yesA?.call_id;
  const told = await stromaAbout(bob, R.bob, call, "notify", 90000).catch(() => null);
  check("C7", "Alice replies oui: approved, mail.send run by the HTTP executor (done); Bob is told",
    yesA?.status === "done" && yesA?.output?.state === "done" && told && /done/.test(told.content.body),
    { yesA, told: told?.content });

  // The same yes again: answered as the first, nothing runs twice.
  const again = await reply(alice, R.alice, sol?.event_id ?? "$none", "oui");
  facts.again = await answer(alice, R.alice, again, 90000);

  // A secret in a message is refused (it would stay in the room's history).
  // A message refused before it is read as a request is answered by its event ID.
  const secretEv = await structured(bob, R.bob, ".request.v1", { id: "secret-" + RUN, action: "account.set",
    input: { node: PLAN.dupont, capability: "mail", account: { smtp_url: "smtp://never:in-a-message@x" } } }, "account.set");
  facts.secret_answer = await answer(bob, R.bob, secretEv).catch((e) => ({ error: String(e) }));
}

// WIDGETS series (stroma-08): a device-only action asked through the API (as a widget does) waits for the person's own
// confirmation; Alice confirms it from her verified device.
async function widgetsScenario() {
  const alice = await login("alice", "A1");
  await identity(alice, "alice");
  await join(alice, R.alice);
  const av = await ensureVerified(alice, R.alice);
  await sleep(3000);
  const warmA = await warm(alice, R.alice);
  // As a widget does: an OpenID token, a session, the call through the API (once this device can read the answer).
  const tok = await alice.getOpenIdToken();
  const session = await (await fetch(PLAN.api + "/login/openid", { method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ ...tok, user_id: alice.getUserId() }) })).json();
  const res = await fetch(PLAN.api + "/actions/space.set_visibility", { method: "POST",
    headers: { "Content-Type": "application/json", Authorization: "Bearer " + session.token },
    body: JSON.stringify({ node: PLAN.node, visibility: "internal" }) });
  const held = await res.json().catch(() => ({}));
  facts.held_http = res.status;
  facts.held = held;
  facts.call = held.call_id;
  const sol = await stromaAbout(alice, R.alice, held.call_id, "solicit").catch(() => null);
  const yes = await reply(alice, R.alice, sol?.event_id ?? "$none", "approve");
  const yesA = await answer(alice, R.alice, yes, 90000);
  facts.confirm_status = yesA?.output?.state ?? yesA?.status;
  check("W10a", "Alice is asked in her encrypted command room to confirm from this device; she approves from her verified device",
    warmA?.status === "read" && sol && /Confirm from this device/.test(sol.content.body) && yesA?.status === "done",
    { av, warmA, sol: sol?.content, yesA });
}

// SOCLE series (oz-stroma-02): Alice, verified, opens Web to the members of the run's root (space.set_visibility is
// device-only in the bench model), then approves from her device what the series proposed meanwhile (a role proposed
// by a crew member, an entry on request).
async function socleScenario() {
  const alice = await login("alice", "A1");
  await identity(alice, "alice");
  await join(alice, R.alice);
  const av = await ensureVerified(alice, R.alice);
  await sleep(3000);
  const warmA = await warm(alice, R.alice);
  const vid = "vis-" + RUN;
  await structured(alice, R.alice, ".request.v1", { id: vid, action: "space.set_visibility",
    input: { node: PLAN.internal, visibility: "internal" } }, "space.set_visibility");
  facts.visibility = await answer(alice, R.alice, vid);
  facts.verified = { av, warm: warmA?.status };
  const p = await phase("visible", { visibility: facts.visibility });
  facts.approved = {};
  for (const call of p.calls ?? []) {
    const sol = await stromaAbout(alice, R.alice, call, "solicit", 90000).catch(() => null);
    const yes = sol ? await reply(alice, R.alice, sol.event_id, "oui") : null;
    facts.approved[call] = yes ? await answer(alice, R.alice, yes, 90000) : { solicited: false };
  }
}

// MCP series (stroma-10): Bob delegates to his agent Eve from his verified device, approves what she asks outside the
// delegation, revokes it, delegates again for a few seconds. The series (mcp.py) drives Eve's MCP client at each phase.
async function phase(name, data) {
  const f = (process.env.STATE || "/state") + "/phase-" + name + ".json";
  try { fs.unlinkSync(f); } catch {}
  out({ need: "phase", name, data });
  await until(() => fs.existsSync(f), "phase " + name, 600000, 500);
  const answer = JSON.parse(fs.readFileSync(f, "utf8"));
  fs.unlinkSync(f);
  return answer;
}

async function mcpScenario() {
  const bob = await login("bob", "B1");
  await identity(bob, "bob");
  await join(bob, R.bob);
  const bv = await ensureVerified(bob, R.bob);
  await sleep(3000);
  const warmB = await warm(bob, R.bob);
  // Delegation from Bob's verified device: tickets and space.create on Website, role.* too (beyond his rights there).
  const g1 = "grant-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id: g1, action: "delegation.grant",
    input: { agent: PLAN.agent, node: PLAN.website, actions: ["tickets.*", "space.create", "role.*"], duration: "2h",
             note: "MCP series " + RUN } }, "delegation.grant");
  const d1 = await answer(bob, R.bob, g1);
  facts.d1 = d1;
  check("M4", "Bob delegates to his agent from his verified device (delegation.grant: tickets.*, space.create, role.* on " +
    "Website, 2 h): done, with the delegation's id",
    warmB?.status === "read" && d1?.status === "done" && /^dlg_/.test(d1?.output?.id ?? ""), { bv, warmB, d1 });

  const p1 = await phase("delegated", { d1: d1?.output?.id });
  // Eve asked an action outside the delegation: Bob is asked in his command room and approves from his device.
  const sol = await stromaAbout(bob, R.bob, p1.held, "solicit", 90000).catch(() => null);
  const yes = sol ? await reply(bob, R.bob, sol.event_id, "oui") : null;
  const yesA = yes ? await answer(bob, R.bob, yes, 90000) : null;
  facts.approve = yesA;
  check("M8", "Bob is asked in his encrypted command room (asked by an agent, outside the delegation) and approves from " +
    "his verified device: the held call runs",
    sol && /agent/.test(sol.content.body) && sol.content[NS + ".approval.v1"]?.requester === bob.getUserId()
      && yesA?.status === "done" && yesA?.output?.state === "done", { sol: sol?.content, yesA });

  await phase("approved", {});
  const rv = "revoke-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id: rv, action: "delegation.revoke", input: { agent: PLAN.agent } }, "delegation.revoke");
  facts.revoke = await answer(bob, R.bob, rv);
  await phase("revoked", { revoke: facts.revoke });
  const g2 = "short-" + RUN;
  await structured(bob, R.bob, ".request.v1", { id: g2, action: "delegation.grant",
    input: { agent: PLAN.agent, node: PLAN.website, actions: ["space.create"], duration: PLAN.short } }, "delegation.grant (short)");
  facts.d2 = await answer(bob, R.bob, g2);
  await phase("short", { d2: facts.d2 });
}

// One person's verified device, driven by a developer's series (an overlay's series/<name>.py, through
// requests.run_client with on_phase): PLAN.user signs in, keeps her identity, joins her command room (PLAN.rooms[user]),
// is verified, then does what each phase "step" answers, until {end: true}:
//   {request: {action, input}}             sent from the device as a structured request; gives Stroma's answer
//   {approve: call_id, decision?: reject}  a reply to Stroma's solicitation about that call (approve by default)
// The data of each phase is the outcome of the previous step ({ready} first, then {answer}, {solicitation}, {error}).
const STARTED = Date.now().toString(36);
async function deviceScenario() {
  const user = PLAN.user;
  const room = PLAN.rooms[user];
  const c = await login(user, "D1");
  // reset: the series saw that the kept key is no longer the account's default secret storage key (devices.py key)
  await identity(c, user, { reset: !!PLAN.reset_identity });
  await join(c, room);
  const v = await ensureVerified(c, room);
  await sleep(3000);
  const w = await warm(c, room);
  check("D1", user + "'s device signs in, is verified and answered in the command room", w?.status === "read", { v, w });
  let last = { ready: w?.status === "read" };
  facts.steps = 0;
  for (let i = 0; i < 100; i++) {
    const step = await phase("step", last);
    if (!step || step.end) break;
    facts.steps += 1;
    try {
      if (step.request) {
        // unique across the runs of one series (a request ID seen before gets the stored answer, never run again)
        const id = "device-" + RUN + "-" + STARTED + "-" + i;
        await structured(c, room, ".request.v1", { id, action: step.request.action, input: step.request.input ?? {} },
          step.request.action);
        last = { answer: await answer(c, room, id, 90000) };
      } else if (step.approve) {
        const sol = await stromaAbout(c, room, step.approve, "solicit", 90000);
        const ev = await reply(c, room, sol.event_id, step.decision === "reject" ? "non" : "oui");
        last = { solicitation: sol.content, answer: await answer(c, room, ev, 90000) };
      } else {
        last = { error: "unknown step" };
      }
    } catch (e) {
      last = { error: String(e?.message ?? e).slice(0, 300) };
    }
  }
}

try {
  if (PLAN.mode === "approval") await approvalScenario();
  else if (PLAN.mode === "device") await deviceScenario();
  else if (PLAN.mode === "mcp") await mcpScenario();
  else if (PLAN.mode === "capabilities") await capabilitiesScenario();
  else if (PLAN.mode === "widgets") await widgetsScenario();
  else if (PLAN.mode === "socle") await socleScenario();
  else await requestsScenario();
  out({ facts });
} catch (e) {
  out({ code: "Q99", label: "the encrypted client ran to the end", ok: false, detail: String(e?.stack ?? e).slice(0, 600) });
  out({ facts });
} finally {
  for (const c of clients) {
    try { await c.logout(true); } catch {}
    try { c.stopClient(); } catch {}
  }
  process.exit(0);
}
