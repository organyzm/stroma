// SPDX-License-Identifier: AGPL-3.0-or-later
// The Actions widget of the command center (stroma-16, stroma-18): one app, one screen per action. Every action
// Stroma ships has its own screen (actions/stroma/<id>/widget/screen.js, served at ./screens/<id>.js) built with
// the kit (./kit.js): the tree to pick a space, the people of a space to pick a person, a recap in plain words.
// An action without a screen of its own (one added later) gets the generic form, built from its input schema
// (./form.js), with the same pieces. Signed in with the person's OpenID token through the widget SDK; every run is
// POST /actions/{name} (the single write path), checked again by Stroma.
import { commandOf, fieldsOf, offered } from "./form.js";
import { el, inputOf, kit, said, wordsOf } from "./kit.js";
import { connect, widgetParams } from "../sdk/index.js";

const API = new URL("../../", import.meta.url).href.replace(/\/$/, ""); // <origin>/_stroma/v0
const params = widgetParams(location.search);
const wanted = new URLSearchParams(location.search).get("action") || "";
const $ = (id) => document.getElementById(id);
const state = { session: null, actions: [], spaces: [], current: null, screen: null, values: {}, seq: 0 };
document.body.dataset.state = "loading";

function status(text, error = false) {
  $("status").textContent = text;
  $("status").classList.toggle("error", error);
}

async function loadSpaces() {
  const rows = [];
  let cursor = null;
  do {
    const page = await state.session.request("GET", "/tree?limit=2000" + (cursor ? "&cursor=" + cursor : ""));
    rows.push(...page.nodes);
    cursor = page.next_cursor;
  } while (cursor);
  state.spaces = rows;
}

const labelOf = (a) => a.label ?? a.name;

function renderList() {
  const nav = $("list");
  nav.replaceChildren();
  const list = offered(state.actions, { expert: $("show-expert").checked, query: $("search").value });
  let group = "";
  for (const a of list) {
    if (a.category !== group) {
      group = a.category;
      nav.append(el("h2", { className: "group", textContent: group === "main" ? "Everyday" : "Expert" }));
    }
    const b = el("button", { type: "button", className: "item" + (state.current?.name === a.name ? " selected" : ""), dataset: { action: a.name } },
      el("span", { className: "i-label", textContent: labelOf(a) }),
      el("span", { className: "cmd", textContent: "!" + (a.command ?? a.name) }));
    b.addEventListener("click", () => pick(a.name));
    nav.append(b);
  }
  if (!list.length) nav.append(el("p", { className: "empty", textContent: "No action matches. Tick Expert to see them all." }));
}

/** The generic form of an action without a screen of its own, with the kit's pieces. */
function genericScreen(k, a) {
  const fields = fieldsOf(a).map((f) => {
    const o = { label: f.label, help: f.help, optional: !f.required };
    if (f.input === "space") return k.space(f.name, { ...o, top: f.nullable ? "The top level" : undefined });
    if (f.input === "choice") return k.choice(f.name, { ...o, options: f.options });
    if (f.input === "boolean") return k.toggle(f.name, o);
    if (f.input === "secret") return k.secret(f.name, o);
    if (f.input === "number") return k.number(f.name, o);
    if (f.input === "json") return k.json(f.name, o);
    if (f.input === "package") return k.file(f.name, o);
    if (/^@/.test(f.help ?? "") || f.name === "user") return k.person(f.name, o);
    return k.text(f.name, o);
  });
  return k.screen({ fields, verb: labelOf(a), intro: a.widget && !a.socle ? "This action has its own widget in this room; this form does the same." : undefined });
}

async function screenOf(a) {
  const k = kit({ session: state.session, action: a, spaces: state.spaces });
  if (a.socle && a.widget) {
    try {
      const mod = await import("./screens/" + encodeURIComponent(a.name) + ".js");
      return mod.default(k, a);
    } catch (e) {
      console.warn("screen of " + a.name + ": " + e.message);
    }
  }
  return genericScreen(k, a);
}

async function pick(name) {
  const a = state.actions.find((x) => x.name === name);
  if (!a) return status("No action " + name + " here.", true);
  const seq = ++state.seq;
  state.current = a;
  state.values = {};
  document.body.classList.add("picked");
  renderList();
  const s = await screenOf(a);
  if (seq !== state.seq) return;
  state.screen = s;
  document.body.dataset.screen = a.name;
  drawScreen();
}

function drawScreen() {
  const a = state.current;
  const s = state.screen;
  const pane = $("pane");
  const values = state.values;
  const recap = el("p", { className: "recap", id: "recap", ariaLive: "polite" });
  const cmd = el("code", { className: "command", id: "command" });
  const go = el("button", { type: "submit", className: "go", id: "run", textContent: s.verb ?? "Run" });
  const result = el("section", { className: "result", id: "result", hidden: true, ariaLive: "polite" });
  const out = el("div", { className: "read-out", id: "read-out" });
  const mounted = [];
  const update = (changedField) => {
    for (const m of mounted) if (m.field.name !== changedField) m.node.refresh?.();
    let input = {};
    let missing = [];
    try { ({ input, missing } = inputOf(s.fields, values)); } catch (e) { missing = [e.message]; }
    if (s.input) input = s.input(input, values);
    if (s.kind === "run") {
      const words = wordsOf(s.fields, values);
      const text = missing.length ? "" : (s.recap ? s.recap(values, words) : "");
      recap.textContent = text || (missing.length ? "To fill in: " + missing.join(", ") + "." : "");
      recap.classList.toggle("pending", !!missing.length);
      go.disabled = !!missing.length;
      cmd.textContent = commandOf(a, input);
      if (s.panel) { const p = pane.querySelector(".panel"); if (p) p.replaceChildren(s.panel(values, words) ?? ""); }
    } else if (s.kind === "read" && !missing.length) readNow(input, out);
  };
  const form = el("form", { className: "screen", id: "form", noValidate: true },
    el("header", { className: "s-head" },
      el("button", { type: "button", className: "back", textContent: "All actions", ariaLabel: "Back to all actions", onclick: () => document.body.classList.remove("picked") }),
      el("h1", { id: "form-title", textContent: labelOf(a) }),
      el("p", { className: "summary", id: "form-summary", textContent: a.summary }),
      s.intro ? el("p", { className: "intro", textContent: s.intro }) : null));
  for (const f of s.fields) {
    const node = f.mount(values, (n) => update(n));
    mounted.push({ field: f, node });
    form.append(node);
  }
  if (s.kind === "custom") {
    form.append(s.mount({ session: state.session, spaces: state.spaces, redraw: drawScreen }) ?? "");
    form.addEventListener("submit", (e) => e.preventDefault());
  } else if (s.kind === "run") {
    if (s.panel) form.append(el("div", { className: "panel" }));
    form.append(el("div", { className: "plate" }, recap, el("div", { className: "row" }, go, cmd)));
    form.addEventListener("submit", (e) => { e.preventDefault(); run(input0(), recap); });
  } else {
    form.append(out);
    form.addEventListener("submit", (e) => e.preventDefault());
  }
  pane.replaceChildren(form, result);
  const input0 = () => {
    const r = inputOf(s.fields, values);
    return s.input ? s.input(r.input, values) : r.input;
  };
  update();
  pane.scrollTop = 0;
}

async function readNow(input, out) {
  const a = state.current;
  const s = state.screen;
  try {
    out.classList.add("busy");
    const r = await state.session.call(a.name, input);
    if (state.current !== a) return;
    out.replaceChildren(s.render(r.output ?? {}, { session: state.session, spaces: state.spaces, reload: () => readNow(input, out) }) ?? "");
    document.body.dataset.last = "read";
  } catch (err) {
    out.replaceChildren(el("p", { className: "result error", textContent: "⛔ " + err.message }));
  } finally {
    out.classList.remove("busy");
  }
}

async function uploadPackage(file) {
  const fd = new FormData();
  fd.append("package", file);
  const res = await fetch(API + "/action-packages", { method: "POST", headers: { Authorization: "Bearer " + state.session.token }, body: fd });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error?.message ?? body.message ?? body.error ?? "the package was refused (" + res.status + ")");
  return body.upload;
}

async function run(input, recap) {
  const a = state.current;
  const s = state.screen;
  const values = state.values;
  try {
    for (const f of s.fields) if (f.type === "file" && values[f.name]) input[f.name] = await uploadPackage(values[f.name]);
    $("run").disabled = true;
    status("Running…");
    const out = await state.session.call(a.name, input);
    Object.assign(document.body.dataset, { last: out.status, call: out.call_id ?? "" });
    if (out.status === "held") {
      show("held", "⏸ " + labelOf(a) + " " + out.reason + ". You will be told in Impulse.");
    } else {
      show("done", "✅ " + said(a, s.fields, values), s.after ? s.after(out.output ?? {}, values) : null);
      await loadSpaces().catch(() => {});
    }
    status("");
  } catch (err) {
    Object.assign(document.body.dataset, { last: "error", code: err.code ?? "" });
    show("error", "⛔ " + err.message);
    status("");
  } finally {
    $("run").disabled = false;
  }
}

function show(kind, text, extra) {
  const r = $("result");
  r.hidden = false;
  r.className = "result " + kind;
  r.replaceChildren(el("p", { textContent: text }), extra ?? "");
  r.scrollIntoView({ block: "nearest" });
}

async function main() {
  try {
    status("Signing in…");
    state.session = await connect({ api: API, params });
    $("who").textContent = state.session.userId;
    document.body.dataset.user = state.session.userId;
    state.actions = (await state.session.request("GET", "/actions")).actions ?? [];
    await loadSpaces();
    status("");
    document.body.dataset.state = "ready";
  } catch (err) {
    Object.assign(document.body.dataset, { state: "error", code: err.code ?? "" });
    return status("⛔ " + err.message, true);
  }
  $("search").addEventListener("input", renderList);
  $("show-expert").addEventListener("change", renderList);
  if (wanted && state.actions.some((a) => a.name === wanted && a.category === "expert")) $("show-expert").checked = true;
  renderList();
  if (wanted) pick(wanted);
}

main();
