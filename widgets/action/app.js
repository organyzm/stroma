// SPDX-License-Identifier: AGPL-3.0-or-later
// The Actions widget of the command center (stroma-16): every action the person may launch, and for each one a form
// built from its input schema. Signed in with the person's OpenID token through the widget SDK; every run is
// POST /actions/{name} (the single write path), checked again by Stroma. An action with its own widget (a received
// action) shows there instead; the thread of the command center is the same form for clients without widgets.
import { commandOf, fieldsOf, inputOf, offered } from "./form.js";
import { connect, widgetParams } from "../sdk/index.js";

const API = new URL("../../", import.meta.url).href.replace(/\/$/, ""); // <origin>/_stroma/v0
const params = widgetParams(location.search);
const wanted = new URLSearchParams(location.search).get("action") || "";
const $ = (id) => document.getElementById(id);
const state = { session: null, actions: [], spaces: [], current: null };
document.body.dataset.state = "loading";

function status(text, error = false) {
  $("status").textContent = text;
  $("status").classList.toggle("error", error);
}

const el = (tag, props = {}, ...kids) => {
  const e = Object.assign(document.createElement(tag), props);
  for (const k of kids) e.append(k);
  return e;
};

async function loadSpaces() {
  const rows = [];
  let cursor = null;
  do {
    const page = await state.session.request("GET", `/tree?limit=2000${cursor ? `&cursor=${cursor}` : ""}`);
    rows.push(...page.nodes);
    cursor = page.next_cursor;
  } while (cursor);
  state.spaces = rows.filter((r) => !r.archived_effective);
}

function renderList() {
  const nav = $("list");
  nav.replaceChildren();
  const list = offered(state.actions, { expert: $("show-expert").checked, query: $("search").value });
  let group = "";
  for (const a of list) {
    if (a.category !== group) {
      group = a.category;
      nav.append(el("div", { className: "group", textContent: group === "main" ? "Main" : "Expert" }));
    }
    const b = el("button", { type: "button", className: "item" },
      el("span", { className: "cmd", textContent: "!" + (a.command ?? a.name) }),
      el("span", { className: "sum", textContent: a.summary }));
    if (state.current?.name === a.name) b.classList.add("selected");
    b.addEventListener("click", () => pick(a.name));
    nav.append(b);
  }
  if (!list.length) nav.append(el("p", { className: "muted group", textContent: "No action matches." }));
}

function control(f) {
  const id = "f-" + f.name;
  if (f.input === "choice") {
    const s = el("select", { id, name: f.name });
    s.append(el("option", { value: "", textContent: f.required ? "— choose —" : "—" }));
    for (const o of f.options) s.append(el("option", { value: o, textContent: o }));
    return s;
  }
  if (f.input === "space") {
    const s = el("select", { id, name: f.name });
    s.append(el("option", { value: "", textContent: f.required ? "— a space —" : "—" }));
    if (f.nullable) s.append(el("option", { value: "-top-", textContent: "(the top level)" }));
    for (const sp of state.spaces) {
      s.append(el("option", { value: sp.id, textContent: "\u00a0\u00a0".repeat(sp.depth) + sp.name + " · " + sp.kind }));
    }
    return s;
  }
  if (f.input === "boolean") return el("input", { id, name: f.name, type: "checkbox" });
  if (f.input === "secret") return el("input", { id, name: f.name, type: "password", autocomplete: "off" });
  if (f.input === "number") return el("input", { id, name: f.name, type: "number" });
  if (f.input === "json") return el("textarea", { id, name: f.name, rows: 3, placeholder: "JSON" });
  if (f.input === "package") return el("input", { id, name: f.name, type: "file", accept: ".zip,application/zip" });
  return el("input", { id, name: f.name, type: "text", autocomplete: "off" });
}

function pick(name) {
  const a = state.actions.find((x) => x.name === name);
  if (!a) return status("no action " + name, true);
  state.current = a;
  $("hint").hidden = true;
  $("result").hidden = true;
  $("form").hidden = false;
  $("form-title").textContent = "!" + (a.command ?? a.name) + "  ·  " + a.name;
  $("form-summary").textContent = a.summary;
  $("form-custom").hidden = !(a.widget && !a.socle);
  $("form-custom").textContent = "This action has its own widget in this room; this form does the same.";
  const box = $("fields");
  box.replaceChildren();
  for (const f of fieldsOf(a)) {
    const c = control(f);
    const label = el("label", { htmlFor: c.id }, f.label, f.required ? el("span", { className: "req", textContent: " *" }) : "");
    const help = f.input === "secret" ? (f.help ? f.help + " — " : "") + "a secret: sent to Stroma only, never written in a message"
      : f.input === "package" ? "the zip of the action's folder (action.toml, its schema, a static widget)" : f.help;
    box.append(el("div", { className: "field" }, label, c, help ? el("span", { className: "help", textContent: help }) : ""));
  }
  $("command").textContent = "!" + (a.command ?? a.name);
  renderList();
}

async function uploadPackage(file) {
  const fd = new FormData();
  fd.append("package", file);
  const res = await fetch(API + "/action-packages", { method: "POST", headers: { Authorization: "Bearer " + state.session.token }, body: fd });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error?.message ?? body.message ?? "the package was refused (" + res.status + ")");
  return body.upload;
}

async function run(e) {
  e.preventDefault();
  const a = state.current;
  const fields = fieldsOf(a);
  const values = {};
  try {
    for (const f of fields) {
      const c = $("f-" + f.name);
      if (f.input === "boolean") values[f.name] = c.checked;
      else if (f.input === "package") values[f.name] = c.files?.[0] ? await uploadPackage(c.files[0]) : "";
      else values[f.name] = c.value;
    }
    const { input, missing } = inputOf(fields, values);
    if (missing.length) return status("missing: " + missing.join(", "), true);
    $("run").disabled = true;
    status("running " + a.name + "…");
    const out = await state.session.call(a.name, input);
    Object.assign(document.body.dataset, { last: out.status, call: out.call_id ?? "" });
    show(out.status, out.status === "held"
      ? "⏸ Waiting: " + out.reason + " (call " + out.call_id + "). You will be told in Impulse."
      : "✅ Done (call " + out.call_id + ").", out.output);
    $("command").textContent = commandOf(a, input);
    status("");
  } catch (err) {
    Object.assign(document.body.dataset, { last: "error", code: err.code ?? "" });
    show("error", "⛔ " + (err.code ? err.code + ": " : "") + err.message);
    status("");
  } finally {
    $("run").disabled = false;
  }
}

function show(kind, text, output) {
  const r = $("result");
  r.hidden = false;
  r.className = "result " + kind;
  r.replaceChildren(el("div", { textContent: text }));
  if (output && typeof output === "object" && Object.keys(output).length) r.append(el("pre", { textContent: JSON.stringify(output, null, 2) }));
}

async function main() {
  try {
    status("signing in…");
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
  $("form").addEventListener("submit", run);
  if (wanted && state.actions.some((a) => a.name === wanted && a.category === "expert")) $("show-expert").checked = true;
  renderList();
  if (wanted) pick(wanted);
}

main();
