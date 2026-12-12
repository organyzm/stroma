// SPDX-License-Identifier: Apache-2.0
// Builds the Stroma site's pages (site/*.html) from the content below and site/img/captures.json (whose account,
// which screen, when: written by site/captures/capture.mjs). No dependency: node site/build.mjs.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SITE = path.dirname(fileURLToPath(import.meta.url));
const REPO = "https://github.com/organyzm/stroma";
const BLOB = REPO + "/blob/main/";
const caps = JSON.parse(fs.readFileSync(path.join(SITE, "img/captures.json"), "utf8"));
const sizes = JSON.parse(fs.readFileSync(path.join(SITE, "img/sizes.json"), "utf8"));
const NAMES = { lea: "Lea", tom: "Tom", dupont: "Ms Dupont", claude: "Claude" };
const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const person = (acc) => { const u = acc.slice(1).split(":")[0]; return (NAMES[u] || u) + " (<code>" + esc(acc) + "</code>)"; };
const used = new Set();
const ID = caps.ids || {};

/** A screenshot on its slide: the picture, then the label (client, account, date, what it shows). */
function shot(name, alt, opts = {}) {
  const c = caps.shots[name];
  if (!c) throw new Error("no screenshot " + name + " in img/captures.json");
  used.add(name);
  const sz = sizes[name]; const [w, h] = sz.part;
  const i = c.screen.indexOf(": ");
  const where = i < 0 ? c.screen : c.screen.slice(0, i), what = i < 0 ? "" : c.screen.slice(i + 2);
  const account = c.account ? "signed in as " + person(c.account) : "no Matrix account";
  return '<figure class="slide' + (opts.narrow ? " narrow" : "") + '">'
    + '<a class="full" href="img/' + name + '.full.webp"><img src="img/' + name + '.webp" alt="' + esc(alt) + '" width="' + w + '" height="' + h + '"' + (opts.eager ? "" : ' loading="lazy"') + "></a>"
    + '<figcaption><span class="who">' + esc(where) + "</span>, " + account + ", " + esc(c.at.slice(0, 10)) + "."
    + (what ? '<span class="what">' + esc(what) + "</span>" : "")
    + (sz.cropped ? '<span class="what">Part of the screen; <a href="img/' + name + '.full.webp">the whole screen</a> (' + sz.full.join(" × ") + ").</span>" : "")
    + "</figcaption></figure>";
}
const pair = (a, b) => '<div class="pair">' + a + b + "</div>";
const pre = (text) => "<pre><code>" + esc(text.trim()).replace(/(^|\n)(\s*(?:#|\/\/)[^\n]*)/g, '$1<span class="c">$2</span>') + "</code></pre>";
const note = (html) => '<div class="note">' + html + "</div>";
const sec = (title, html) => "<section><h2>" + esc(title) + "</h2>" + html + "</section>";
const link = (file, text) => '<a href="' + BLOB + file + '">' + text + "</a>";

const FEATURES = [
  {
    slug: "setup", title: "Install in one command", thumb: "setup-approval-asked",
    line: "The administrator runs one command; the owners set the organisation up in Element.",
    lead: "The administrator runs one command. Then Stroma asks the owners, in Element, how to set the organisation up, and one of them approves it.",
    body: () => [
      "<p>The administrator of the Matrix server runs <code>stroma init</code> once, with the owners' Matrix IDs. It writes " +
      "the secrets, the file the homeserver loads, Stroma's configuration and a compose file; with Synapse it also adds Stroma " +
      "to <code>homeserver.yaml</code> (a copy is kept). That is the only gesture outside Element.</p>",
      sec("The administrator's gesture", pre(`
stroma init --homeserver https://matrix.acme.example \\
            --owner @lea:acme.example --owner @tom:acme.example \\
            --public-url https://stroma.acme.example \\
            --synapse /etc/synapse/homeserver.yaml
systemctl restart synapse && docker compose up -d
`)),
      "<p>At its first start, Stroma opens two rooms for each owner: the <b>command center</b>, where actions start, and " +
      "<b>Impulse</b>, where approvals and news arrive. In Impulse, a welcome message explains what happens next.</p>",
      shot("setup-impulse-welcome", "Element Web as Lea: her Impulse room at the first start; Stroma's welcome message, its thread holds the questions.", { eager: true }),
      "<p>Stroma asks her to verify its device, like a new device of her own: Element shows the request; the emojis to compare are also on " +
      "Stroma's page. She can also start it herself from the member Stroma. From then on Stroma knows that her answers come from her.</p>",
      shot("setup-verify-request", "Element Web as Lea: Stroma's verification request, at the first start."),
      "<p>The questions come in the thread: first what members will be able to do (for information, nothing to install), " +
      "then the organisation's name, then how its spaces nest, as a poll.</p>",
      pair(
        shot("setup-questionnaire", "Element Web as Lea: the thread lists the actions by category, then asks the organisation's name."),
        shot("setup-kinds-poll", "Element Web as Lea: a poll offers the kinds of spaces, each with its hierarchy."),
      ),
      "<p>The setup is itself an action, so it waits for approval: every owner gets the summary and a poll " +
      "<b>Approve / Reject</b>. One owner is enough; the others read who approved it.</p>",
      pair(
        shot("setup-approval-asked", "Element Web as Lea: the setup proposed in Impulse, with its summary and the poll Approve / Reject."),
        shot("setup-approval-tom", "Element Web as Tom: the same request in his Impulse."),
      ),
      pair(
        shot("setup-approved-lea", "Element Web as Lea: approved, the organisation is set up."),
        shot("setup-approved-tom", "Element Web as Tom: Approved by Lea, and his role of owner."),
      ),
      note("<p>Once approved, the setup runs a series of logged actions: it loads the kinds, creates the organisation, names " +
           "the other owners and starts Stroma's default <b>flows</b>: matching the rooms with the tree every night and whenever " +
           "someone changes them by hand, reminding approvers, posting news in Impulse. An owner lists them with " +
           "<code>!flows</code> and can stop or add one, again as approved actions.</p>"),
      "<p>" + link("docs/install.md", "Installation guide") + ", " + link("docs/tutorials/01-install.md", "tutorial 1") + ".</p>",
    ],
  },
  {
    slug: "deep-nesting", title: "Deep nesting", thumb: "nesting-element",
    line: "Projects, deliverables and tasks are spaces too, each with its own discussion and members.",
    lead: "Projects, deliverables and tasks are spaces too, each with its own discussion and members, thousands of them, as deep as you need.",
    body: () => [
      "<p>Lea runs Acme Studio. She built its tree with a few calls of the SDK; Stroma keeps it in Postgres and projects it " +
      "onto Matrix, so Element draws it in its space panel like any other spaces. A task is a room, with the <b>Tree</b> " +
      "widget pinned at the top.</p>",
      shot("nesting-element", "Element Web: the space panel shows Acme Studio, Dupont Bakery, Website redesign, Homepage and Online shop nested; the Write copy room is open with the Tree widget listing the whole organisation.", { eager: true }),
      "<p>Every space has a stable ID, a readable slug plus a short key such as <code>" + ID.copy + "</code>. Rename it and " +
      "the slug follows; move it and the key stays. <code>!tree</code> in the command center lists them, with links to open each room.</p>",
      shot("nesting-tree-command", "Element Web: Lea's command center; Stroma's answer to !tree lists every space of Acme Studio with its kind and stable ID."),
      note("<p><b>Clients</b> is a folder. In the bench's model a folder has no room of its own, so Element hangs Dupont Bakery " +
           "directly under Acme Studio, while the Tree widget and <code>!tree</code> show the folder. Which kinds get a room, " +
           "and when, is the model's choice (<code>hydrate</code>). The bench's model has no <i>client</i> kind, so Dupont Bakery is a project here.</p>"),
      sec("The code behind it", pre(`
import { signInWithPassword } from "@matrix-stroma/sdk";
const s = await signInWithPassword({ api, homeserver, user: "lea", password });

const acme     = await s.spaces.create({ name: "Acme Studio", kind: "organization" });
const clients  = await s.spaces.create({ name: "Clients", kind: "folder", parent: acme.id });
const dupont   = await s.spaces.create({ name: "Dupont Bakery", kind: "project", parent: clients.id });
const redesign = await s.spaces.create({ name: "Website redesign", kind: "project", parent: dupont.id });
const homepage = await s.spaces.create({ name: "Homepage", kind: "deliverable", parent: redesign.id });
const copy     = await s.spaces.create({ name: "Write copy", kind: "task", parent: homepage.id });
`) + "<p>The same from Element: <code>!create task Write copy under " + ID.homepage + "</code> in the command center, or the " +
      "Tree widget's <b>New space</b>.</p>"),
    ],
  },
  {
    slug: "permissions", title: "Permissions that flow", thumb: "permissions-dupont",
    line: "A role given on a space applies to every space below it.",
    lead: "A role given on a space applies to every space below it. Stroma ships a default authorization model, and you can extend or override it.",
    body: () => [
      "<p>Lea gave Tom <b>member</b> on Website redesign and Ms Dupont, the bakery's owner, <b>guest</b> on Homepage. Neither " +
      "was given anything on Write copy, two levels down: their roles flow there. Stroma invited both to its room, opened " +
      "each one's command center, and the E-mail widget there, a capability enabled on Acme Studio, answers each of them from the model.</p>",
      pair(
        shot("permissions-tom", "Element Web as Tom: his command center with the Tree, Actions and E-mail widgets; the E-mail form, which he may fill, lists the spaces he works in.", { eager: true }),
        shot("permissions-dupont", "Element Web as Ms Dupont: her command center; the E-mail widget says she can see the space but not send from it, with a Request access button."),
      ),
      "<p>Ms Dupont's widget gives the reason in words: <i>guest on Homepage (1 level above); contribute needs member or owner</i>. " +
      "The same answer comes from the API (<code>GET /can</code>) and the command line.</p>",
      note("<p>What Element shows and Stroma does not decide: Ms Dupont's message composer is open. Stroma makes room " +
           "membership follow roles and gives owners moderator power, but a guest's plain messages in a room are not " +
           "blocked by power levels today. <code>message.write</code> is checked where a message goes through Stroma " +
           "(the API, widgets, agents).</p>"),
      sec("The code behind it", pre(`
await s.roles.grant(redesign, "@tom:acme.example", "member");
await s.roles.grant(homepage, "@dupont:bakery.fr", "guest");

# stroma can @dupont:bakery.fr contribute ${ID.copy}
no: @dupont:bakery.fr has guest on Homepage (1 level above); contribute needs member or owner
`) + "<p>The default model (" + link("models/default.yaml", "models/default.yaml") + "): <code>owner</code> includes " +
      "<code>member</code>, which includes <code>guest</code>; <code>view</code> for guests, <code>contribute</code> for members, " +
      "<code>manage</code> and <code>approve</code> for owners. Your model <code>extends: stroma/default</code>.</p>"),
    ],
  },
  {
    slug: "actions", title: "Actions", thumb: "approval-tom-asks",
    line: "Built-in actions and your capabilities, checked against the model through one path.",
    lead: "Everything a user can do is an action checked against the model: the built-in ones (view, create, move, write, invite…) and your capabilities, actions on the outside world served by your own HTTP endpoints.",
    body: () => [
      "<p>Each person has a <b>command center</b> with Stroma, an encrypted room opened when they get a role. Any action of " +
      "the catalog is launched there by its <code>!command</code>; written alone, Stroma asks what it needs in a thread, " +
      "one question at a time (the Actions widget is the same form in Element Web); Stroma answers in the same room. Here Tom asks the " +
      "<code>mail.send</code> capability to e-mail the client: the model lets a member ask, and the capability's " +
      "manifest says an owner approves before it leaves.</p>",
      shot("approval-tom-asks", "Element Web as Tom: his command center; he typed mail.send with the node, recipient, subject and text; Stroma answers that it is held, waiting for Lea.", { eager: true }),
      "<p>The command center is opened for each person when they get a role. The <b>Tree</b> and <b>Actions</b> widgets " +
      "sit above the conversation with Stroma: Actions lists what the person may launch and builds each form from the " +
      "action's input.</p>",
      shot("center-lea", "Element Web as Lea: her command center; the Tree widget (Acme Studio and its spaces) and the Actions widget (!archive, !ask, !create…) above Stroma's welcome."),
      pair(
        shot("form-thread", "Element Web as Lea: she wrote !create alone; in its thread Stroma asked kind, then name, then showed the recap with a poll Run it? Confirm or Cancel."),
        shot("form-widget", "Element Web as Lea: the Actions widget open on !rename, the space picked among hers, the new name typed."),
      ),
      "<p>Every call, built-in or capability, leaves a line in the room of the space it concerns: who, which action, " +
      "the outcome, from which device, and the call's ID. Never the input.</p>",
      shot("actions-journal", "Element Web as Lea: the Write copy room; Stroma's lines say mail.send by Tom, held, and approval.decide by Lea, done, with device and call IDs."),
      sec("A capability", "<p>A capability is an HTTP service you run, in any language. The bench runs the README's " +
      "e-mail capability (" + link("examples/capabilities/send-email", "Python") + "); in TypeScript, with the SDK:</p>" + pre(`
// capabilities/mail.ts
import { capability } from "@matrix-stroma/sdk";

export default capability({
  name: "mail",
  account: "space",                        // one shared mailbox, set on a space, inherited
  actions: {
    send: {
      requires: "contribute",              // members may ask to e-mail the client...
      approval: { by: "manage" },          // ...an owner approves before it leaves
      input: { to: "string", subject: "string", text: "string" },
      async run({ input, account }) { /* send with account.smtpUrl */ return { sent: true }; },
    },
  },
});
`) + "<p>Stroma checks every call against the model, then calls your endpoint, signed. " + link("docs/capabilities.md", "Capabilities") + ".</p>"),
    ],
  },
  {
    slug: "moves", title: "Moves", thumb: "moves-after-lea",
    line: "Reorganise freely: IDs, links and history survive, permissions follow the new place.",
    lead: "Reorganise freely. IDs, links and history survive, and permissions follow the new place.",
    body: () => [
      "<p>The bakery wants an online shop, and the homepage belongs there now. Lea moves Homepage, with Write copy below it, " +
      "under Online shop, from her command center.</p>",
      shot("moves-command", "Element Web as Lea: her command center; she typed !move homepage under online-shop; Stroma answers space.move done, from your verified device.", { eager: true }),
      shot("moves-after-lea", "Element Web as Lea: the space panel now shows Homepage under Online shop; the Write copy room is the same, with its history and a line saying Stroma removed Tom."),
      "<p>The rooms are the same rooms: same Matrix IDs, same history, same stable IDs in Stroma. What changed is who " +
      "belongs. Tom's role came from Website redesign, so Stroma took him out of Homepage and Write copy. Ms Dupont's role " +
      "was given on Homepage itself, so it moved with it.</p>",
      pair(
        shot("moves-after-tom", "Element Web as Tom after the move: the Write copy room tells him Stroma removed him, no role on Write copy any more; his space panel shows Website redesign only."),
        shot("moves-after-dupont", "Element Web as Ms Dupont after the move: she still has Homepage and the Write copy room; the Tree widget shows Homepage under Online shop."),
      ),
      shot("moves-tree-after", "Element Web as Lea: !tree after the move; Homepage and Write copy keep their stable IDs under Online shop."),
      sec("The code behind it", pre(`
const shop = await s.spaces.create({ name: "Online shop", kind: "project", parent: dupont.id });
await s.spaces.move(homepage, shop, { dryRun: true });   // who gains or loses access
await s.spaces.move(homepage, shop);
`) + "<p>In Element: <code>!move " + ID.homepage + " under " + ID.shop + "</code>. The dry run's answer (who gains or " +
      "loses access) comes from the API (<code>POST /preview/space.move</code>); it is not shown in Element.</p>"),
    ],
  },
  {
    slug: "approval", title: "Human approval", thumb: "approval-lea-asked",
    line: "Sensitive actions wait for someone who holds the right.",
    lead: "Sensitive actions wait for someone who holds the right, and that person decides from their own device.",
    body: () => [
      "<p>Tom's <code>mail.send</code> is held (see <a href=\"actions.html\">Actions</a>). Lea is an owner, so Stroma asks her, " +
      "in Impulse, her second room with Stroma, where the approvals and the news arrive.</p>",
      shot("approval-lea-asked", "Element Web as Lea: her Impulse room; Stroma's message Approval asked: Tom asks mail.send on Write copy, with the input, reply approve or reject, then its poll.", { eager: true }),
      "<p>She replies <b>approve</b> to that message (or answers the poll that follows it: an encrypted event of her device too). A reply, never a reaction: Matrix doesn't encrypt reactions and the " +
      "server could forge them. The reply comes from her verified device; Stroma checks that before it acts.</p>",
      shot("approval-lea-approved", "Element Web as Lea: her reply approve quotes Stroma's request; Stroma answers approved, mail.send of Tom, done, with the call and decision IDs."),
      pair(
        shot("approval-tom-done", "Element Web as Tom: his Impulse room; Stroma tells him mail.send on Write copy was approved by Lea, done."),
        shot("approval-mailpit", "Mailpit, the bench's mail catcher: the e-mail Your homepage from studio@ to contact@bakery.example, First draft is ready."),
      ),
      note("<p>The last picture is not Element: it is Mailpit, the bench's test mailbox, where the capability's e-mail lands.</p>"),
      sec("The code behind it", pre(`
const req = await tom.call("mail.send", {
  node: copy.id, to: "contact@bakery.fr", subject: "Your homepage", text: "First draft is ready.",
});
// → { status: "held", call_id: "0193…", reason: "waits for manage on Write copy" }
await lea.approvals.list();          // what waits for Lea
await tom.wait(req.call_id);         // → { status: "done", output: { sent: true } }
`) + "<p>Approvals expire after 7 days unless the model says otherwise. " + link("docs/approval.md", "Approval") + ".</p>"),
    ],
  },
  {
    slug: "requests", title: "Requests the server can't forge", thumb: "forge-emoji-element",
    line: "A request reaches Stroma as an end-to-end encrypted message from the user's own device.",
    lead: "A request reaches Stroma as an end-to-end encrypted message from the user's own device, in their command center. Stroma checks where it came from before it acts, with the keys Matrix already manages.",
    body: () => [
      "<p>Once, each person verifies Stroma like a new device. In Element: the member Stroma of the command center, " +
      "<b>Verify</b>, emojis. Stroma shows its emojis on its own verification page, served over HTTPS, not through Matrix; " +
      "someone compares them and confirms there.</p>",
      pair(
        shot("forge-emoji-element", "Element Web as Lea: the right panel shows the seven emojis of the verification with They match and They don't match.", { eager: true }),
        shot("forge-emoji-page", "Stroma's verification page, dark, showing the same seven emojis for @lea, the numbers, and They match and They don't match buttons."),
      ),
      "<p>From then on, Stroma acts on a request only if it was encrypted by a device Lea signed, with a master key it " +
      "verified, unchanged since. Something asked through the API, where only the homeserver vouches for the caller, " +
      "waits for her device when the model says so: here, making Acme Studio internal.</p>",
      shot("forge-device-confirm", "Element Web as Lea: her Impulse room; Stroma asks her to confirm space.set_visibility asked from a session the homeserver alone vouches for; she replies approve and it runs."),
      note("<p>The verification page is Stroma's, not Element's: Element has no way to show a third party's emojis. " +
           "QR verification is not offered yet. Witnesses and portable proofs (levels 2 and 3 of the README) are not built.</p>"),
      sec("The configuration", pre(`
[requests]       # Stroma's device in each person's command center
enabled = true
identity = "verified"                 # or "tofu"
verify_code_file = "/run/secrets/stroma_verify_code"
`) + "<p>" + link("docs/requests.md", "Requests from devices") + ", " + link("docs/security.md", "security and its limits") + ".</p>"),
    ],
  },
  {
    slug: "any-client", title: "Any Matrix client", thumb: "anyclient-narrow",
    line: "Launch and approve actions from Element or any other client, not only your own front end.",
    lead: "Launch and approve actions from Element or any other client, not only from your own front end.",
    body: () => [
      "<p>Nothing on this site needed a Stroma front end. Lea, Tom and Ms Dupont used a stock Element Web: spaces and rooms, " +
      "text commands and replies in an encrypted conversation, widgets pinned by Stroma. The same screens at phone width:</p>",
      shot("anyclient-narrow", "Element Web in a 390 pixel wide window as Tom: his command center with Stroma's answers.", { narrow: true, eager: true }),
      "<div class=\"mosaic\">" + MOSAIC.map((n) => '<a href="img/' + n + '.full.webp"><img src="img/thumb/' + n + '.webp" alt="" loading="lazy" width="560" height="350"><span>' + esc(caps.shots[n].screen.split(": ")[1] || caps.shots[n].screen) + "</span></a>").join("") + "</div>",
      note("<p><b>Element X</b> was not captured: it runs on phones, and these screenshots are taken by a script driving a " +
           "browser. Requests and approvals are ordinary encrypted messages and replies, which any client with end-to-end " +
           "encryption and cross-signing sends; Element X does not show widgets yet (" + link("docs/ECARTS.md", "deviations") + ").</p>" +
           "<p>Not everything can be typed: a text command has no way to write a list (quotes group words), so a delegation " +
           "(<code>actions: [...]</code>) is asked through the API or the SDK and confirmed from the device (see <a href=\"agents.html\">Agents</a>).</p>"),
    ],
  },
  {
    slug: "agents", title: "Agents", thumb: "agents-held",
    line: "An AI agent acts on behalf of a Matrix user, never beyond that user's rights.",
    lead: "An MCP server lets an AI agent act on behalf of a Matrix user: never beyond that user's rights, and only within what the user delegated.",
    body: () => [
      "<p>Claude is an agent with its own Matrix account. Tom lets it work on Website redesign: open tickets and create " +
      "spaces, for eight hours. The delegation is asked through the API and waits for Tom's own device; he approves in Element.</p>",
      pair(
        shot("agents-delegate-ask", "Element Web as Tom: his Impulse room; Stroma asks him to confirm delegation.grant to Claude, asked through the API.", { eager: true }),
        shot("agents-delegate", "Element Web as Tom: he replied approve; Stroma answers delegation.grant done."),
      ),
      "<p>Claude then talks to Stroma's MCP server. It opens a ticket (delegated: done at once, in Tom's name, with Claude " +
      "named). It asks to open the ticket's room, which Tom did not delegate: that waits for Tom. It tries to make itself " +
      "owner: refused, since Tom isn't one.</p>",
      shot("agents-held", "Element Web as Tom: his Impulse room; Stroma asks him to approve space.hydrate asked by Claude for him."),
      shot("agents-room", "Element Web as Tom: the room of the task Draft the homepage copy, created once he approved; the Tree widget lists the task under Website redesign."),
      note("<p>What Element does not show: the agent's side. Here Claude is a script speaking MCP (no language model), signed in " +
           "with the token exchange of its Matrix OpenID token. Its answers, as Stroma gave them:</p>" + AGENT_OUT()),
      sec("The code behind it", pre(`
{ "mcpServers": { "acme": { "url": "https://stroma.acme.example/_stroma/mcp" } } }
`) + pre(`
// Tom, through the API: held until he confirms from his device
await tom.call("delegation.grant", {
  agent: "@claude:acme.example", node: redesign.id,
  actions: ["tickets.*", "space.create"], duration: "8h", note: "Homepage work",
});
`) + "<p>" + link("docs/mcp.md", "Agents and MCP") + ".</p>"),
    ],
  },
];

const MOSAIC = ["nesting-element", "permissions-tom", "permissions-dupont", "approval-tom-asks", "approval-lea-approved",
  "moves-after-lea", "forge-emoji-element", "agents-held", "actions-journal"];

function AGENT_OUT() {
  const a = caps.agent || {};
  const lines = [];
  if (a.opened) lines.push("tickets_open        → " + a.opened.status + (a.opened.output?.ticket ? ", " + a.opened.output.ticket : "") + (a.opened.on_behalf_of ? ", on behalf of " + a.opened.on_behalf_of : ""));
  if (a.held) lines.push("call_action space.hydrate → " + a.held.status + (a.held.reason ? ": " + a.held.reason : ""));
  if (a.refused) lines.push("call_action role.grant owner → " + a.refused.status + ": " + (a.refused.error || "").replace(/^refused: /, ""));
  return lines.length ? pre(lines.join("\n")) : "";
}

const MARK = '<svg viewBox="0 0 26 26" aria-hidden="true"><rect x="1" y="1" width="24" height="24" rx="9" ry="9" fill="none" stroke="currentColor" stroke-width="2"/><rect x="6" y="6" width="14" height="14" rx="5" fill="none" stroke="currentColor" stroke-width="2"/><rect x="10.5" y="10.5" width="5" height="5" rx="1.5" fill="#c94470"/></svg>';

function page({ file, title, description, main, current }) {
  const nav = FEATURES.map((f) => '<a href="' + f.slug + '.html"' + (current === f.slug ? ' aria-current="page"' : "") + ">" + esc(f.title) + "</a>");
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(title)}</title>
<meta name="description" content="${esc(description)}">
<link rel="stylesheet" href="style.css">
<link rel="icon" href="favicon.svg" type="image/svg+xml">
</head>
<body>
<a class="skip" href="#main">Skip to content</a>
<header class="top"><div class="wrap">
<a class="mark" href="index.html">${MARK}Stroma</a>
<nav aria-label="Site"><a href="index.html#features">Features</a><a href="${REPO}#readme">README</a><a href="${BLOB}docs/install.md">Install</a><a href="${REPO}">GitHub</a></nav>
</div></header>
<main id="main">
${main}
</main>
<footer class="foot"><div class="wrap">
<p>Stroma is open source: the server under AGPL-3.0-or-later, the SDKs under Apache-2.0. <a href="${REPO}">organyzm/stroma</a>.</p>
<p>Every screenshot is a real screen, taken by <a href="${REPO}/tree/main/site/captures">a script</a> that builds the README's Quickstart on Stroma's test bench and drives Element Web ${esc(caps.element || "")} in a headless browser, on ${esc(caps.taken || "")}. Nothing is drawn or retouched. Features: ${nav.join(", ")}.</p>
</div></footer>
</body>
</html>
`;
}

const TISSUE = `<div class="tissue" aria-label="The Quickstart's tree: Acme Studio contains Clients, which contains Dupont Bakery, Website redesign, Homepage and Write copy, nested.">
<div class="cell"><div class="name">Acme Studio <span class="who"><b>Lea</b> owner</span></div>
 <div class="cell folder"><div class="name">Clients <small>folder</small></div>
  <div class="cell"><div class="name">Dupont Bakery <small>client</small></div>
   <div class="cell"><div class="name">Website redesign <span class="who"><b>Tom</b> member</span></div>
    <div class="cell"><div class="name">Homepage <span class="who"><b>Ms Dupont</b> guest</span></div>
     <div class="cell core"><div class="name">Write copy <small>task</small></div></div>
    </div>
   </div>
  </div>
 </div>
</div>
</div>`;

function home() {
  const list = FEATURES.map((f) => `<li><div><h3><a href="${f.slug}.html">${esc(f.title)}</a></h3><p>${esc(f.line)}</p></div><a href="${f.slug}.html" tabindex="-1" aria-hidden="true"><img src="img/thumb/${f.thumb}.webp" alt="" width="560" height="350" loading="lazy"></a></li>`).join("\n");
  return page({ file: "index.html", title: "Stroma: turn a Matrix server into an organisation", current: "home",
    description: "Stroma adds nested spaces, permissions that flow, actions, moves, human approval and agents to any Matrix homeserver. Real screenshots of Element Web.",
    main: `<div class="wrap">
<div class="hero">
<div>
<h1>Turn a Matrix server into an organisation.</h1>
<p>Matrix gives you accounts, rooms, end-to-end encryption and federation. Stroma, an application service next to your homeserver, adds what an organisation needs on top: spaces nested as deep as you like, roles that flow down them, actions checked against a model, human approval, and agents that act for people.</p>
<p>People keep their Matrix client. This site shows what they see in Element.</p>
<div class="cta"><a class="btn primary" href="${REPO}#readme">Read the README</a><a class="btn" href="${BLOB}docs/install.md">Install Stroma 0.1.0</a></div>
</div>
${TISSUE}
</div>
</div>
<div class="band" id="features"><div class="wrap">
<h2>What people see once Stroma is on the server</h2>
<p class="lead">Each page below is one feature of the README, shown with screenshots of Element Web signed in as Lea, Tom or Ms Dupont from the Quickstart, on Stroma's test bench. When Element doesn't show something, the page says so.</p>
<ul class="features">
${list}
</ul>
</div></div>` });
}

function featurePage(f, i) {
  const prev = FEATURES[i - 1], next = FEATURES[i + 1];
  const pager = '<nav class="pager" aria-label="Features">'
    + (prev ? '<a href="' + prev.slug + '.html"><span>Previous</span>' + esc(prev.title) + "</a>" : '<a href="index.html"><span>Back to</span>All features</a>')
    + (next ? '<a class="next" href="' + next.slug + '.html"><span>Next</span>' + esc(next.title) + "</a>" : '<a class="next" href="index.html"><span>Back to</span>All features</a>')
    + "</nav>";
  return page({ file: f.slug + ".html", title: f.title + ": Stroma", current: f.slug, description: f.lead,
    main: '<div class="wrap feature"><p class="crumb"><a href="index.html">Stroma</a> / ' + esc(f.title) + "</p><h1>" + esc(f.title) + '</h1><p class="lead">' + esc(f.lead) + "</p>" + f.body().join("\n") + pager + "</div>" });
}

// --check: the committed pages are what this file writes (CI), nothing written.
const CHECK = process.argv.includes("--check");
const out = { "index.html": home(), "favicon.svg": MARK.replace('aria-hidden="true"', 'xmlns="http://www.w3.org/2000/svg"').replace(/currentColor/g, "#2b2350") + "\n" };
FEATURES.forEach((f, i) => { out[f.slug + ".html"] = featurePage(f, i); });
const stale = [];
for (const [file, text] of Object.entries(out)) {
  const p = path.join(SITE, file);
  if (CHECK) { if (!fs.existsSync(p) || fs.readFileSync(p, "utf8") !== text) stale.push(file); }
  else fs.writeFileSync(p, text);
}
for (const n of used) for (const f of ["img/" + n + ".webp", "img/" + n + ".full.webp", "img/thumb/" + n + ".webp"])
  if (!fs.existsSync(path.join(SITE, f))) stale.push(f + " (missing)");
if (stale.length) { console.error("site: not what site/build.mjs writes (run node site/build.mjs): " + stale.join(", ")); process.exit(1); }
const unused = Object.keys(caps.shots).filter((n) => !used.has(n) && !MOSAIC.includes(n));
console.log("pages:", 1 + FEATURES.length, "| screenshots used:", used.size, unused.length ? "| not used: " + unused.join(", ") : "");
