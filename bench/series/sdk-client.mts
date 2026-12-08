// SPDX-License-Identifier: AGPL-3.0-or-later
// The SDK series' third-party script (stroma-09): written with @matrix-stroma/sdk only, as a developer would. It replays the
// README's Acme quickstart (build the organisation, roles, who can do what, an approval, reorganise) and uses the
// tickets capability (examples/capabilities/tickets, written with capability() and serve()). Run by series/sdk.py in a
// node container on the bench server (host network): node --conditions=stroma-source sdk-client.mts
// Prints one JSON line per check ({code, label, ok, detail}) and a last line {facts}.
import { StromaError, signInWithPassword } from "@matrix-stroma/sdk";
import type { Stroma } from "@matrix-stroma/sdk";

const PLAN = JSON.parse(process.env.PLAN ?? "{}") as {
  run: string; domain: string; api: string; public: string; homeserver: string; mailpit_host: string;
  passwords: Record<string, string>;
};
const RUN = PLAN.run;
const facts: Record<string, unknown> = {};

function check(code: string, label: string, ok: unknown, detail: unknown = "") {
  console.log(JSON.stringify({ code, label, ok: Boolean(ok), detail: ok ? "" : JSON.stringify(detail).slice(0, 400) }));
}

async function code(p: Promise<unknown>): Promise<string> {
  try {
    await p;
    return "ok";
  } catch (e) {
    return e instanceof StromaError ? String(e.code) : String(e);
  }
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const id = (u: string) => `@${u}:${PLAN.domain}`;

async function signIn(user: string) {
  return signInWithPassword({ api: PLAN.api, homeserver: PLAN.homeserver, user, password: PLAN.passwords[user], deviceName: "stroma sdk series" });
}

async function main() {
  const sessions: Array<{ close(): Promise<void> }> = [];
  let lea: Stroma | undefined;
  let acmeId = "";
  try {
    // S1: sign in (MAS, local accounts), the API's version, here and through Traefik.
    const l = await signIn("alice");
    const tom = await signIn("bob");
    const dupont = await signIn("carla");
    sessions.push(l, tom, dupont);
    lea = l;
    const v = await l.version();
    const pub = (await (await fetch(`${PLAN.public}/_stroma/v1/version`)).json()) as { api?: string };
    const me = await l.whoami();
    check("S1", "three people sign in with @matrix-stroma/sdk (password through MAS, then an OpenID token of their homeserver): " +
      "API version 1, here and through Traefik", l.userId === id("alice") && tom.userId === id("bob") && v.api === "1"
      && pub.api === "1" && me.kind === "person" && Boolean(v.event_ns), { v, pub, me });

    // S2: README §4, the organisation.
    const acme = await l.spaces.create({ name: `Acme Studio ${RUN}`, kind: "organization" });
    acmeId = acme.id;
    const clients = await l.spaces.create({ name: "Clients", kind: "folder", parent: acme.id });
    const bakery = await l.spaces.create({ name: `Dupont Bakery ${RUN}`, kind: "folder", parent: clients.id });
    const redesign = await l.spaces.create({ name: `Website redesign ${RUN}`, kind: "project", parent: bakery.id });
    const homepage = await l.spaces.create({ name: `Homepage ${RUN}`, kind: "deliverable", parent: redesign.id });
    const copy = await l.spaces.create({ name: `Write copy ${RUN}`, kind: "task", parent: homepage.id });
    Object.assign(facts, { acme: acme.id, bakery: bakery.id, redesign: redesign.id, homepage: homepage.id, copy: copy.id });
    const again = await l.spaces.get(copy.key);
    check("S2", "README §4: Acme > Clients > Dupont Bakery > Website redesign > Homepage > Write copy built with " +
      "spaces.create; stable IDs slug~key; the key alone resolves", [acme, clients, bakery, redesign, homepage, copy]
      .every((n) => /^[a-z0-9-]+~[0-9a-z]{6}$/.test(n.id)) && again.id === copy.id && again.parents[0] === homepage.id,
      { copy, again });

    // S3: roles.
    const grants = await Promise.all([
      l.roles.grant(redesign, tom.userId, "member"),
      l.roles.grant(homepage, dupont.userId, "guest"),
    ]);
    check("S3", "roles.grant: Tom (Bob) member of Website redesign, Ms Dupont (Carla) guest of Homepage",
      grants.every((g) => g.status === "done"), grants);

    // S4: README §5, who can do what from Write copy.
    const table: Record<string, boolean[]> = {};
    for (const [who, user] of [["lea", l.userId], ["tom", tom.userId], ["dupont", dupont.userId]]) {
      table[who] = await Promise.all(["view", "contribute", "manage"].map(async (p) => (await l.can(p, copy, user)).allowed));
    }
    const why = await l.can("contribute", copy, tom.userId);
    check("S4", "README §5 from Write copy (view, contribute = message.write and mail.send, manage = space.move): " +
      "Lea all, Tom view and contribute, Ms Dupont view only; with the reason", JSON.stringify(table) ===
      JSON.stringify({ lea: [true, true, true], tom: [true, true, false], dupont: [true, false, false] })
      && why.path.length > 0, { table, why });

    // S5: search in the visible tree, the tree in pages.
    const hits = await tom.spaces.search(`write copy ${RUN}`);
    const seen: string[] = [];
    for await (const n of tom.spaces.tree({ root: redesign, pageSize: 1 })) seen.push(n.id);
    const guest = await dupont.spaces.search(`Homepage ${RUN}`);
    check("S5", "search in what each sees (Tom finds Write copy with the names above it; Ms Dupont her Homepage); the tree " +
      "under Website redesign page by page", hits.length === 1 && hits[0].id === copy.id
      && hits[0].path.join(" / ").endsWith(`Website redesign ${RUN} / Homepage ${RUN}`)
      && seen.join() === [redesign.id, homepage.id, copy.id].join() && guest.some((n) => n.id === homepage.id),
      { hits, seen, guest });

    // S6: capabilities enabled with their account (write-only).
    const secret = `smtp://lea:pw-${RUN}@${PLAN.mailpit_host}:1025`;
    const en = await l.capabilities.enable(acme, "mail", { settings: { from: `studio-${RUN}@${PLAN.domain}` }, account: { smtp_url: secret } });
    const at = await l.capabilities.at(copy);
    const manifests = await l.capabilities.list();
    const mail = at.capabilities.find((c) => c.capability === "mail");
    check("S6", "capabilities.enable(acme, mail, {account}) done; on Write copy mail holds from Acme with the field name " +
      "only; the manifests list mail and tickets", en.status === "done" && mail?.enabled && mail.installed_on === acme.key
      && JSON.stringify(mail.account?.fields) === '["smtp_url"]' && !JSON.stringify(at).includes(`pw-${RUN}`)
      && manifests.some((m) => m.name === "tickets") && manifests.some((m) => m.name === "mail"), { en, at });

    // S7: README §6, an approval.
    const subjectHeld = `Your homepage ${RUN}`;
    const held = await tom.call("mail.send", { node: copy.id, to: `contact-${RUN}@bakery.example`, subject: subjectHeld, text: "First draft is ready." });
    facts.subject_held = subjectHeld;
    let mine: Awaited<ReturnType<Stroma["approvals"]["list"]>> = [];
    for (let i = 0; i < 10 && !mine.some((a) => a.call_id === held.call_id); i++) {
      mine = await l.approvals.list();
      if (!mine.some((a) => a.call_id === held.call_id)) await sleep(1000);
    }
    const asked = await tom.approvals.get(held.call_id);
    const journal = await tom.calls.get(held.call_id);
    const hidden = await code(dupont.approvals.get(held.call_id));
    check("S7", "README §6: Tom's mail.send is held for manage; Lea finds it in approvals.list(), Tom follows it " +
      "(approvals.get, calls.get), Ms Dupont cannot see it", held.status === "held"
      && mine.some((a) => a.call_id === held.call_id && a.by.permission === "manage") && asked.state === "pending"
      && journal.status === "held" && journal.held?.by.permission === "manage" && hidden === "not_found",
      { held, mine: mine.length, asked: asked.state, journal: journal.status, hidden });
    const device = await code(l.approvals.approve(held.call_id));
    check("S8", "a decision needs the person's own device: approvals.approve without one is refused by the SDK " +
      "(needs_device), never sent as a session", device === "needs_device", device);

    // S9: Lea sends at once (she holds manage).
    const subjectNow = `Signed contract ${RUN}`;
    const now = await l.call("mail.send", { node: copy.id, to: `contact-${RUN}@bakery.example`, subject: subjectNow });
    facts.subject_now = subjectNow;
    check("S9", "README §5: Lea's mail.send runs at once (she is her own approver)", now.status === "done"
      && (now.output as { sent?: boolean })?.sent === true, now);

    // S10: the typed generic call refused with its stable code.
    const refused = await code(dupont.call("space.create", { name: `Nope ${RUN}`, kind: "task", parent: copy.id }));
    check("S10", "a guest's space.create is refused with the stable code (refused)", refused === "refused", refused);

    // S11: README §8, reorganise.
    const shop = await l.spaces.create({ name: `Online shop ${RUN}`, kind: "project", parent: bakery.id });
    const dry = await l.spaces.move(homepage, shop, { dryRun: true });
    const moved = await l.spaces.move(homepage, shop);
    const kind = await l.spaces.setKind(copy, "deliverable");
    const after = await Promise.all([l.can("contribute", copy, tom.userId), l.can("view", copy, dupont.userId)]);
    const grown = await l.spaces.get(copy);
    check("S11", "README §8: the move previewed (who gains or loses access: Tom) then done; Tom, whose role came from " +
      "Website redesign, may no longer contribute there, Ms Dupont keeps her guest role; a task grew up (set_kind)", "impacts" in dry && JSON.stringify(dry).includes(tom.userId)
      && moved.status === "done" && kind.status === "done" && !after[0].allowed && after[1].allowed
      && grown.kind === "deliverable" && grown.id === copy.id, { dry, after, grown });

    // S12: the tickets capability (written with the SDK), a call back as the person.
    const tk = await l.capabilities.enable(bakery, "tickets");
    const title = `Fix header ${RUN}`;
    const opened = await tom.call("tickets.open", { node: redesign.id, title });
    const out = (opened.status === "done" ? opened.output : {}) as { ticket?: string; opened_by?: string };
    const ticket = out.ticket ? await tom.spaces.get(out.ticket) : null;
    facts.ticket = out.ticket;
    check("S12", "tickets.open (a capability written with capability() and serve()) creates a task under Website " +
      "redesign through the API, as Tom", tk.status === "done" && opened.status === "done" && ticket?.kind === "task"
      && ticket.parents[0] === redesign.id && out.opened_by === tom.userId, { tk, opened, ticket });

    // S13: Tom's journal: the call and the call back, both his.
    const calls: Array<{ action: string; input: any; status: string; actor: { user: string } }> = [];
    for await (const c of tom.calls.list({ pageSize: 2 })) {
      calls.push(c);
      if (calls.length >= 6) break;
    }
    check("S13", "Tom's journal (calls.list, newest first): the space.create of the ticket made with the call's bounded " +
      "token, and tickets.open, both as Tom", calls.some((c) => c.action === "space.create" && c.input.name === title
      && c.status === "done" && c.actor.user === tom.userId) && calls.some((c) => c.action === "tickets.open"
      && c.status === "done"), calls.map((c) => [c.action, c.status]));

    // S14: the guest refused; the catalog has the manifest the SDK wrote; an operation by id.
    const guestTicket = await code(dupont.call("tickets.open", { node: homepage.id, title: `Guest ${RUN}` }));
    const schema = await l.action("tickets.open");
    const byOp = await l.op("getNode", { node: acme.key });
    check("S14", "Ms Dupont (guest) refused tickets.open; tickets.open in the catalog from the SDK's manifest (title " +
      "required, body optional); typed operation getNode", guestTicket === "refused"
      && (schema.input_schema as any).required?.includes("title") && !(schema.input_schema as any).required?.includes("body")
      && byOp.id === acme.id, { guestTicket, schema: schema.input_schema });

    // S15: the archive reaches the capability as a signed webhook (serve() checks it and calls onEvent).
    const before = (await tom.call("tickets.stats", { node: redesign.id })) as { output?: { archived?: number } };
    const arch = out.ticket ? await l.spaces.archive(out.ticket) : null;
    let stats: any = before.output;
    for (let i = 0; i < 30 && !(stats?.archived > (before.output?.archived ?? 0)); i++) {
      await sleep(1000);
      const s = await tom.call("tickets.stats", { node: redesign.id });
      stats = s.status === "done" ? s.output : stats;
    }
    check("S15", "the ticket archived: node.archived reaches the capability as a signed webhook (serve() → onEvent)",
      arch?.status === "done" && stats?.archived > (before.output?.archived ?? 0), { before: before.output, stats });
  } catch (e) {
    check("S99", "the SDK script ran to the end", false, e instanceof Error ? `${e.name}: ${e.message} ${JSON.stringify((e as any).body ?? "")}` : String(e));
  } finally {
    if (lea && acmeId) await lea.spaces.archive(acmeId).catch(() => undefined);
    for (const s of sessions) await s.close();
    console.log(JSON.stringify({ facts }));
  }
}

await main();
