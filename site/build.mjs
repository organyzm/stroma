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
    slug: "install", title: "1. Karim installs, Lea sets up", thumb: "setup-approval-asked",
    line: "One command for the administrator; the organisation is set up in Element, approved by its owner.",
    lead: "September. Acme Studio already talks in Matrix. Karim, who runs the server, adds Stroma with one command; Lea, the founder, sets the organisation up from Element.",
    body: () => [
      "<p>Karim gives one command, with the owners of the organisation: Lea, and Tom who leads the projects. Stroma writes " +
      "what the Matrix server needs and starts next to it. That is the only gesture outside Element.</p>",
      sec("Karim's command", pre("stroma init --homeserver https://matrix.acme.example \\\n            --owner @lea:acme.example --owner @tom:acme.example \\\n            --public-url https://stroma.acme.example --synapse /etc/synapse/homeserver.yaml\nsystemctl restart synapse && docker compose up -d")),
      "<p>Lea opens Element. Two new rooms wait for her: her <b>command center</b>, where every action starts, and " +
      "<b>Impulse</b>, where what waits for her arrives. Stroma introduces itself in Impulse.</p>",
      shot("setup-impulse-welcome", "Element Web as Lea: her Impulse room at the first start, Stroma's welcome; its thread holds the questions.", { eager: true }),
      "<p>Stroma asks her to check it once, like a new device of her own: emojis to compare. From then on, Stroma knows " +
      "that what she asks comes from her.</p>",
      shot("setup-verify-request", "Element Web as Lea: Stroma's verification request."),
      "<p>A few questions in the thread: the organisation's name, then how its spaces nest, in a poll. The list of what " +
      "members will be able to do comes for information: nothing to install.</p>",
      pair(
        shot("setup-questionnaire", "Element Web as Lea: the thread lists the actions, then asks the organisation's name."),
        shot("setup-kinds-poll", "Element Web as Lea: a poll offers the ways spaces can nest."),
      ),
      "<p>Setting up the organisation is itself an action, so it waits for an owner's approval: each owner gets the " +
      "summary and a poll. One is enough; Tom reads that Lea approved it.</p>",
      pair(
        shot("setup-approval-asked", "Element Web as Lea: the setup proposed in Impulse, with its poll Approve / Reject."),
        shot("setup-approved-tom", "Element Web as Tom: Approved by Lea, and his role of owner."),
      ),
      note("<p>Approved, the setup runs as a series of recorded actions: the kinds of spaces, the organisation itself, the " +
           "owners' roles, and Stroma's routine work (see chapter 9).</p>"),
    ],
  },
  {
    slug: "build", title: "2. Lea builds the organisation", thumb: "screen-create",
    line: "Spaces inside spaces, created from a word in the command center or a screen that asks only what it needs.",
    lead: "Clients, their projects, the deliverables and tasks: each is a space, as deep as the work goes.",
    body: () => [
      "<p>Lea writes <code>!create</code> alone in her command center. Stroma asks what it needs in a thread, one question " +
      "at a time, then the recap with a poll to confirm.</p>",
      shot("form-thread", "Element Web as Lea: !create alone; in its thread Stroma asks the kind, then the name, then shows the recap with a poll.", { eager: true }),
      "<p>In Element Web, the <b>Actions</b> widget at the top of the command center does the same with a screen per " +
      "action. For <i>Create a space</i>: the name, the place picked in the tree, the kind among those allowed there. " +
      "Before the button, a sentence says what will happen.</p>",
      shot("screen-create", "Element Web as Lea: the Actions widget, Create a space: Launch plan, under Website redesign, its kind, and the sentence of what will happen."),
      "<p>Element draws the tree in its space panel like any other spaces; each task has its own room. Moves and renames " +
      "never break a link.</p>",
      shot("nesting-element", "Element Web as Lea: the space panel shows Acme Studio, Dupont Bakery, Website redesign, Homepage and Online shop nested; the Write copy room is open with the Tree widget."),
      shot("nesting-tree-command", "Element Web as Lea: her command center; !tree lists every space of Acme Studio."),
      note("<p>On the test bench the first spaces were made by a script, as Lea, through Stroma's API: the same actions, " +
           "the same checks as the command and the widget. <b>Clients</b> is a folder, which gets no room in the bench's " +
           "model, so Element hangs Dupont Bakery directly under Acme Studio.</p>"),
    ],
  },
  {
    slug: "rights", title: "3. Who may do what", thumb: "screen-grant",
    line: "A role given on a space holds on everything below it; people are invited where their role opens.",
    lead: "Lea gives Tom the website project and invites Ms Dupont, the bakery's owner, to follow her homepage.",
    body: () => [
      "<p><i>Give a role</i>: Lea picks the space in the tree, the person among the people of the organisation, the role " +
      "as a button. The sentence tells her the reach: that space and everything below it.</p>",
      shot("screen-grant", "Element Web as Lea: the Actions widget, Give a role: Write copy, Ms Dupont, Member, and the sentence of what will happen.", { eager: true }),
      "<p>Tom is a member of Website redesign; Ms Dupont a guest of Homepage. Neither was given anything on Write copy, " +
      "two levels down: their roles flow there. Stroma invited both to its room. The e-mail action, added by Acme, " +
      "answers each of them from those roles: Tom may ask to send; Ms Dupont may see, with <b>Request access</b>.</p>",
      pair(
        shot("permissions-tom", "Element Web as Tom: his command center; the E-mail widget lists the spaces he works in."),
        shot("permissions-dupont", "Element Web as Ms Dupont: her command center; the E-mail widget says she can see the space but not send from it, with Request access."),
      ),
      shot("people-command", "Element Web as Lea: !people, who is in Website redesign, by their names."),
      note("<p>What Element shows and Stroma does not decide: Ms Dupont's message composer is open in the task's room. " +
           "Stroma makes room membership follow roles, but a guest's plain messages are not blocked by Matrix today.</p>"),
    ],
  },
  {
    slug: "actions", title: "4. An action of Acme's own", thumb: "approval-tom-asks",
    line: "Acme adds the actions it needs (here, e-mailing a client); they get the same word, form and checks.",
    lead: "Acme's developer adds one action: send an e-mail from the studio's mailbox. Members may ask; an owner approves before it leaves.",
    body: () => [
      "<p>An added action looks like Stroma's own: a word in the command center, a form, its place in the Actions widget, " +
      "the same checks. Tom asks to e-mail the client about the first draft; Stroma answers in a sentence: it waits for " +
      "an owner.</p>",
      shot("approval-tom-asks", "Element Web as Tom: his command center; he asks mail.send; Stroma answers that it needs an approval from Lea and that he will be told in Impulse.", { eager: true }),
      shot("center-lea", "Element Web as Lea: her command center with the Tree and Actions widgets above her conversation with Stroma."),
      note("<p>An owner adds an action by sending the zip of its folder (what it asks, who may run it, whether it waits for " +
           "an approval). No code runs from it: the e-mail is sent by a small service Acme runs. " +
           link("docs/actions.md", "Actions") + ", " + link("docs/developers.md", "for developers") + ".</p>"),
    ],
  },
  {
    slug: "approval", title: "5. Lea approves from her phone", thumb: "approval-lea-asked",
    line: "What waits for you arrives in Impulse; one poll answers; the person who asked is told.",
    lead: "Tom's e-mail waits for an owner. Lea gets it in Impulse.",
    body: () => [
      shot("approval-lea-asked", "Element Web as Lea: her Impulse room; Stroma says Tom asks to send an e-mail in Write copy, then the poll.", { eager: true }),
      "<p>She answers the poll (or replies approve): an encrypted message from her own device, which Stroma checks before " +
      "acting. Never a reaction: Matrix does not encrypt reactions, the server could forge them.</p>",
      shot("approval-lea-approved", "Element Web as Lea: approved, and done."),
      pair(
        shot("approval-tom-done", "Element Web as Tom: his Impulse room tells him Lea approved it, done."),
        shot("approval-mailpit", "Mailpit, the bench's test mailbox: the e-mail Your homepage, sent after Lea's approval."),
      ),
      "<p>Every action leaves a short line in the room of its space: who, what, how it ended.</p>",
      shot("actions-journal", "Element Web as Lea: the Write copy room with Stroma's lines: Tom asked, waiting for an approval; Lea approved, done."),
      note("<p>The Mailpit picture is not Element: it is the bench's test mailbox, where the e-mail lands.</p>"),
    ],
  },
  {
    slug: "trust", title: "6. Requests nobody can forge", thumb: "forge-emoji-element",
    line: "A request is an encrypted message from your own device; even the server cannot invent one.",
    lead: "Each person checks Stroma once, like a new device. From then on even the company hosting the Matrix server cannot make Stroma believe someone asked for something.",
    body: () => [
      pair(
        shot("forge-emoji-element", "Element Web as Lea: the emojis of the verification.", { eager: true }),
        shot("forge-emoji-page", "Stroma's verification page: the same emojis."),
      ),
      "<p>Something asked from a screen that only the server vouches for (a widget, the API) waits for the person's own " +
      "device when it matters: here, making Acme Studio visible to the whole organisation.</p>",
      shot("forge-device-confirm", "Element Web as Lea: her Impulse room; Stroma asks her to confirm, from this device, a change asked through the API; she approves and it runs."),
      note("<p>The verification page is Stroma's, served over HTTPS, not Element's: Element cannot show a third party's " +
           "emojis. " + link("docs/security.md", "Security and its limits") + ".</p>"),
    ],
  },
  {
    slug: "agents", title: "7. Claude works for Tom", thumb: "agents-held",
    line: "An AI agent acts for one person, within what they delegated, and never approves.",
    lead: "Tom lets his assistant, Claude, open tickets and create spaces in the website project for a day's work.",
    body: () => [
      "<p>The delegation is asked from Claude's set-up page, through the API; it waits for Tom's own device in Impulse.</p>",
      pair(
        shot("agents-delegate-ask", "Element Web as Tom: his Impulse room; Stroma asks him to confirm from this device: let an agent act for you.", { eager: true }),
        shot("agents-delegate", "Element Web as Tom: approved, done."),
      ),
      "<p>Claude opens a ticket (delegated: done at once, in Tom's name). It asks to open the ticket's room, which Tom did " +
      "not delegate: that waits for Tom. It tries to make itself owner: refused, since Tom is not one.</p>",
      shot("agents-held", "Element Web as Tom: his Impulse room; his agent Claude asks to open a space's room; the poll."),
      shot("agents-room", "Element Web as Tom: the room of the task Claude created, once Tom approved."),
      note("<p>What Element does not show: Claude's side. Here Claude is a script speaking MCP (no language model). " +
           "Its answers, as Stroma gave them:</p>" + AGENT_OUT()),
    ],
  },
  {
    slug: "reorganise", title: "8. February: reorganising", thumb: "screen-move",
    line: "Move a branch of the tree; rooms keep their history, rights follow the new place.",
    lead: "Ms Dupont wants an online shop, and her homepage belongs there now.",
    body: () => [
      "<p><i>Move a space</i>: Lea picks Homepage, then its new place, in the same tree. The sentence says what will happen.</p>",
      pair(
        shot("screen-move", "Element Web as Lea: the Actions widget, Move a space: Homepage under Online shop, and the sentence.", { eager: true }),
        shot("screen-move-done", "Element Web as Lea: after Move, Stroma's sentence."),
      ),
      shot("moves-after-lea", "Element Web as Lea: Homepage now under Online shop; the Write copy room is the same, with its history."),
      "<p>The rooms are the same rooms. What changed is who belongs: Tom's role came from Website redesign, so Stroma took " +
      "him out of Homepage and Write copy; Ms Dupont's was given on Homepage itself, so it moved with it.</p>",
      pair(
        shot("moves-after-tom", "Element Web as Tom after the move: Stroma removed him from Write copy."),
        shot("moves-after-dupont", "Element Web as Ms Dupont after the move: she keeps Homepage."),
      ),
      shot("moves-tree-after", "Element Web as Lea: !tree after the move."),
    ],
  },
  {
    slug: "flows", title: "9. What Stroma does by itself", thumb: "flows-command",
    line: "Routine work is made of actions too: keeping rooms in line, reminding approvers, telling people their news.",
    lead: "Some work nobody asks for: Stroma does it with flows, a trigger and actions, recorded like any other.",
    body: () => [
      shot("flows-command", "Element Web as Lea: her command center; !flows lists what Stroma does by itself and when.", { eager: true }),
      "<p>Each night, and whenever someone changes a room by hand in Matrix, a flow brings the rooms back in line with the " +
      "tree. Another reminds approvers and lets old requests expire. Another tells people in Impulse when they get a " +
      "role. An owner stops or starts them (<code>!stop-flow</code>, <code>!start-flow</code>, or the widget), and adds " +
      "others: each change is an action approved by an owner.</p>",
      note("<p>Coming: a flow a person sets up for themself, a plan of actions with its own trigger.</p>"),
    ],
  },
  {
    slug: "any-client", title: "10. On a phone, in any client", thumb: "anyclient-narrow",
    line: "No front end of Stroma's: Element on the desktop, the web or the phone.",
    lead: "Nothing in this story needed a Stroma app: a stock Element, spaces and rooms, words in an encrypted conversation, widgets.",
    body: () => [
      shot("anyclient-narrow", "Element Web in a 390 pixel wide window as Tom: his command center.", { narrow: true, eager: true }),
      "<div class=\"mosaic\">" + MOSAIC.map((n) => '<a href="img/' + n + '.full.webp"><img src="img/thumb/' + n + '.webp" alt="" loading="lazy" width="560" height="350"><span>' + esc(caps.shots[n].screen.split(": ")[1] || caps.shots[n].screen) + "</span></a>").join("") + "</div>",
      note("<p><b>Element X</b> was not captured: it runs on phones, and these screenshots are taken by a script driving a " +
           "browser. There, the threads of questions and the polls do what the widgets do on the desktop: Element X shows " +
           "no widgets yet.</p>"),
    ],
  },
];

// The pages of the site before stroma-18 (one per feature), kept as links to the chapter that tells it now.
const MOVED = { "setup": "install", "deep-nesting": "build", "permissions": "rights", "moves": "reorganise", "requests": "trust" };

const MOSAIC = ["screen-grant", "nesting-element", "permissions-dupont", "approval-tom-asks", "approval-lea-approved",
  "screen-move", "forge-emoji-element", "agents-held", "flows-command"];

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
<nav aria-label="Site"><a href="index.html#story">The story</a><a href="${REPO}#readme">README</a><a href="${BLOB}docs/install.md">Install</a><a href="${REPO}">GitHub</a></nav>
</div></header>
<main id="main">
${main}
</main>
<footer class="foot"><div class="wrap">
<p>Stroma is open source: the server under AGPL-3.0-or-later, the SDKs under Apache-2.0. <a href="${REPO}">organyzm/stroma</a>.</p>
<p>Every screenshot is a real screen, taken by <a href="${REPO}/tree/main/site/captures">a script</a> that plays Acme Studio's story on Stroma's test bench and drives Element Web ${esc(caps.element || "")} in a headless browser, on ${esc(caps.taken || "")}. Nothing is drawn or retouched. Chapters: ${nav.join(", ")}.</p>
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
  const list = FEATURES.map((f) => "<li><div><h3><a href=\"" + f.slug + ".html\">" + esc(f.title) + "</a></h3><p>" + esc(f.line) + "</p></div><a href=\"" + f.slug + ".html\" tabindex=\"-1\" aria-hidden=\"true\"><img src=\"img/thumb/" + f.thumb + ".webp\" alt=\"\" width=\"560\" height=\"350\" loading=\"lazy\"></a></li>").join("\n");
  const ideas = [
    ["Your command center", "A private, encrypted room with Stroma. Write <code>!create</code>, <code>!move</code>, <code>!grant</code>: Stroma asks what it needs, then says what it did, in a sentence. In Element Web, each action also has its own screen."],
    ["Impulse", "Your second room with Stroma: what waits for your approval and the news that concerns you. One tap on a poll answers."],
    ["Who may do what", "A role given on a space holds on everything below it. Stroma invites people to the rooms their role opens, and removes them when it ends."],
    ["Your own actions", "Send an e-mail from the project's mailbox, open a ticket: your organisation adds the actions it needs, with the same word, screen and checks."],
    ["Agents", "An AI assistant acts for one person, within what they delegated, for a while. It never approves anything."],
    ["Approval and trace", "Some actions wait for someone who may decide. Every action is recorded, and a line in the space's room says who did what."],
  ].map(([h, p]) => "<li><h3>" + esc(h) + "</h3><p>" + p + "</p></li>").join("\n");
  return page({ file: "index.html", title: "Stroma: turn a Matrix space into an organisation", current: "home",
    description: "Stroma turns a Matrix space into an organisation: a command center per person, Impulse for approvals, rights that flow, your own actions, agents. Real screenshots of Element Web.",
    main: "<div class=\"wrap\">\n<div class=\"hero\">\n<div>\n<h1>Turn a Matrix space into an organisation. Actions are the key.</h1>\n" +
      "<p>Your team already talks in Matrix. Stroma adds what an organisation needs around those conversations: spaces inside spaces as deep as the work goes, who may do what in each, and actions (create, move, give a role, invite, approve, send) that are checked, approved when they should be, and written down.</p>\n" +
      "<p>People keep Element. This site follows a small studio for a year, with real screenshots.</p>\n" +
      "<div class=\"cta\"><a class=\"btn primary\" href=\"install.html\">Start the story</a><a class=\"btn\" href=\"" + REPO + "#readme\">Read the README</a></div>\n</div>\n" + TISSUE + "\n</div>\n" +
      "<ul class=\"ideas\">\n" + ideas + "\n</ul>\n</div>\n" +
      "<div class=\"band\" id=\"story\"><div class=\"wrap\">\n<h2>Acme Studio, a year with Stroma</h2>\n" +
      "<p class=\"lead\">Karim runs the Matrix server; Lea founded the studio; Tom leads the projects; Ms Dupont owns a bakery and follows her website; Claude is Tom's assistant. Each chapter shows what they see in Element Web, on Stroma's test bench. When Element does not show something, the chapter says so.</p>\n" +
      "<ul class=\"features\">\n" + list + "\n</ul>\n</div></div>" });
}

function movedPage(from, to) {
  const f = FEATURES.find((x) => x.slug === to);
  return "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>" + esc(f.title) + ": Stroma</title>\n<meta http-equiv=\"refresh\" content=\"0; url=" + to + ".html\">\n<link rel=\"canonical\" href=\"" + to + ".html\">\n</head>\n<body>\n<p>This page is now <a href=\"" + to + ".html\">" + esc(f.title) + "</a>.</p>\n</body>\n</html>\n";
}

function featurePage(f, i) {
  const prev = FEATURES[i - 1], next = FEATURES[i + 1];
  const pager = '<nav class="pager" aria-label="Chapters">'
    + (prev ? '<a href="' + prev.slug + '.html"><span>Previous</span>' + esc(prev.title) + "</a>" : '<a href="index.html"><span>Back to</span>The beginning</a>')
    + (next ? '<a class="next" href="' + next.slug + '.html"><span>Next</span>' + esc(next.title) + "</a>" : '<a class="next" href="index.html"><span>Back to</span>The beginning</a>')
    + "</nav>";
  return page({ file: f.slug + ".html", title: f.title + ": Stroma", current: f.slug, description: f.lead,
    main: '<div class="wrap feature"><p class="crumb"><a href="index.html">Stroma</a> / ' + esc(f.title) + "</p><h1>" + esc(f.title) + '</h1><p class="lead">' + esc(f.lead) + "</p>" + f.body().join("\n") + pager + "</div>" });
}

// --check: the committed pages are what this file writes (CI), nothing written.
const CHECK = process.argv.includes("--check");
const out = { "index.html": home(), "favicon.svg": MARK.replace('aria-hidden="true"', 'xmlns="http://www.w3.org/2000/svg"').replace(/currentColor/g, "#2b2350") + "\n" };
FEATURES.forEach((f, i) => { out[f.slug + ".html"] = featurePage(f, i); });
for (const [from, to] of Object.entries(MOVED)) out[from + ".html"] = movedPage(from, to);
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
console.log("pages:", 1 + FEATURES.length, "| moved:", Object.keys(MOVED).length, "| screenshots used:", used.size, unused.length ? "| not used: " + unused.join(", ") : "");
