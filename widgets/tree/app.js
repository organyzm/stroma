// SPDX-License-Identifier: AGPL-3.0-or-later
// The Tree widget: the whole tree of spaces, create, drag and drop with a preview, archive, change kind, open.
// Every change is an action of /_stroma/v0 (the single write path), signed in with the person's OpenID token
// through the widget SDK (@matrix-stroma/widget-sdk, served next to this widget).
import { allowedKinds, canDrop, canOpen, describeChange, kindLabel } from "./model.js";
import { connect, widgetParams } from "../sdk/index.js";

const API = new URL("../../", import.meta.url).href.replace(/\/$/, ""); // <origin>/_stroma/v0
const params = widgetParams(location.search);
const $ = (id) => document.getElementById(id);
const state = { session: null, kinds: null, all: [], rows: [], selected: null, drag: -1, pending: null, createUnder: null, showArchived: false };

function status(text, error = false) {
  const el = $("status");
  el.textContent = text;
  el.classList.toggle("error", error);
}

function api(method, path, body) {
  return state.session.request(method, path, body);
}

async function signIn() {
  state.session = await connect({ api: API, params });
  $("who").textContent = state.session.userId;
  document.body.dataset.user = state.session.userId;
}

async function loadTree() {
  const rows = [];
  let cursor = null;
  do {
    const page = await api("GET", `/tree?limit=2000${cursor ? `&cursor=${cursor}` : ""}`);
    rows.push(...page.nodes);
    cursor = page.next_cursor;
  } while (cursor);
  state.all = rows;
  applyFilter();
}

/** Archived spaces are hidden unless "Archived" is ticked. */
function applyFilter() {
  state.rows = state.showArchived ? state.all : state.all.filter((r) => !r.archived_effective);
  state.selected = null;
  render();
}

function button(label, onClick, cls = "ghost small") {
  const b = document.createElement("button");
  b.type = "button";
  b.className = cls;
  b.textContent = label;
  b.addEventListener("click", (e) => {
    e.stopPropagation();
    onClick();
  });
  return b;
}

function render() {
  const ul = $("tree");
  ul.replaceChildren();
  $("empty").hidden = state.all.length > 0;
  state.rows.forEach((row, index) => {
    const li = document.createElement("li");
    li.className = "node";
    li.setAttribute("role", "treeitem");
    li.style.setProperty("--depth", row.depth);
    li.dataset.index = index;
    if (row.archived_effective) li.classList.add("archived");
    if (params.node && row.key === params.node) li.classList.add("focus");
    if (state.selected === index) li.classList.add("selected");
    li.draggable = !row.archived_effective;
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = row.name;
    name.title = row.id;
    const kind = document.createElement("span");
    kind.className = "kind";
    kind.textContent = kindLabel(state.kinds, row.kind);
    li.append(name, kind);
    if (row.archived) {
      const b = document.createElement("span");
      b.className = "badge";
      b.textContent = "archived";
      li.append(b);
    }
    const actions = document.createElement("span");
    actions.className = "actions";
    if (!row.archived_effective) {
      if (allowedKinds(state.kinds, row.kind).length) actions.append(button("+", () => openCreate(index)));
      if (canOpen(state.kinds, row.kind)) {
        actions.append(button(row.room_id ? "Go" : "Open", () => openRoom(row)));
      }
      actions.append(kindPicker(row));
      actions.append(button("Archive", () => act("space.archive", { node: row.key }, `${row.name} archived`), "ghost small danger"));
    } else if (row.archived) {
      actions.append(button("Restore", () => act("space.restore", { node: row.key }, `${row.name} restored`)));
    }
    li.append(actions);
    li.addEventListener("click", () => {
      state.selected = index;
      render();
    });
    li.addEventListener("dragstart", (e) => {
      state.drag = index;
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("text/plain", row.key);
    });
    li.addEventListener("dragover", (e) => {
      if (canDrop(state.rows, state.drag, index, state.kinds)) {
        e.preventDefault();
        li.classList.add("drop");
      }
    });
    li.addEventListener("dragleave", () => li.classList.remove("drop"));
    li.addEventListener("drop", (e) => {
      e.preventDefault();
      li.classList.remove("drop");
      previewMove(state.drag, index);
    });
    ul.append(li);
  });
}

function kindPicker(row) {
  const select = document.createElement("select");
  select.className = "small";
  select.setAttribute("aria-label", `Kind of ${row.name}`);
  const parentRow = state.rows.find((r) => r.id === row.parent);
  for (const k of allowedKinds(state.kinds, parentRow ? parentRow.kind : null)) {
    const o = new Option(kindLabel(state.kinds, k), k, false, k === row.kind);
    select.append(o);
  }
  select.addEventListener("click", (e) => e.stopPropagation());
  select.addEventListener("change", () => act("space.set_kind", { node: row.key, kind: select.value }, `${row.name} is now a ${select.value}`));
  return select;
}

async function act(action, input, done) {
  try {
    status("…");
    const out = await api("POST", `/actions/${action}`, input);
    status(out.status === "held" ? `held: ${out.reason}` : done);
    await loadTree();
  } catch (e) {
    status(e.message, true);
  }
}

async function openRoom(row) {
  if (!row.room_id) {
    await act("space.hydrate", { node: row.key }, `${row.name}: its room is being created, you will be invited`);
    return;
  }
  window.open(`https://matrix.to/#/${row.room_id}`, "_blank", "noopener");
}

async function previewMove(from, to) {
  const a = state.rows[from];
  const b = state.rows[to];
  if (!a || !b) return;
  const input = { node: a.key, to: b.key };
  if (a.parents.length > 1 && a.parent) input.from = state.rows.find((r) => r.id === a.parent)?.key;
  try {
    const p = await api("POST", "/preview/space.move", input);
    const names = new Map(state.rows.map((r) => [r.key, r.name]));
    $("preview-title").textContent = `Move ${a.name} under ${b.name}?`;
    const list = $("preview-changes");
    list.replaceChildren(...p.structure.changes.map((c) => Object.assign(document.createElement("li"), { textContent: describeChange(c, names) })));
    for (const i of p.impacts) list.append(Object.assign(document.createElement("li"), { textContent: i.summary }));
    state.pending = { action: "space.move", input, done: `${a.name} moved under ${b.name}` };
    $("preview").hidden = false;
  } catch (e) {
    status(e.message, true);
  }
}

function openCreate(index) {
  const parent = index == null ? null : state.rows[index];
  state.createUnder = parent;
  $("create-under").textContent = parent ? `Under ${parent.name}:` : "At the top level:";
  const select = $("create-kind");
  select.replaceChildren(...allowedKinds(state.kinds, parent ? parent.kind : null).map((k) => new Option(kindLabel(state.kinds, k), k)));
  $("create").hidden = false;
  $("create-name").focus();
}

function wire() {
  $("new-root").addEventListener("click", () => openCreate(null));
  $("show-archived").addEventListener("change", (e) => {
    state.showArchived = e.target.checked;
    applyFilter();
  });
  $("create-cancel").addEventListener("click", () => ($("create").hidden = true));
  $("create").addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = { name: $("create-name").value, kind: $("create-kind").value };
    if (state.createUnder) input.parent = state.createUnder.key;
    $("create").hidden = true;
    $("create-name").value = "";
    await act("space.create", input, `${input.name} created`);
  });
  $("preview-cancel").addEventListener("click", () => {
    $("preview").hidden = true;
    state.pending = null;
  });
  $("preview-apply").addEventListener("click", async () => {
    const p = state.pending;
    $("preview").hidden = true;
    state.pending = null;
    if (p) await act(p.action, p.input, p.done);
  });
}

async function main() {
  wire();
  try {
    status("Signing in…");
    await signIn();
    state.kinds = await api("GET", "/kinds");
    await loadTree();
    status("");
    document.body.dataset.state = "ready";
    document.body.dataset.rows = String(state.all.length);
    const focus = document.querySelector(".node.focus");
    if (focus) focus.scrollIntoView({ block: "center" });
  } catch (e) {
    document.body.dataset.state = "error";
    document.body.dataset.code = e.code ?? "";
    status(e.message, true);
  }
}

main();
