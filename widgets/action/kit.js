// SPDX-License-Identifier: AGPL-3.0-or-later
// The kit of the Actions widget's screens (stroma-18). Every action Stroma ships has its own screen
// (actions/stroma/<id>/widget/screen.js, served at ./screens/<id>.js), built with these pieces: pick a space in
// the tree, pick a person among those of a space, a choice as buttons, a recap in plain words of what will happen,
// and one button named by its verb. A screen never decides anything: running it is POST /actions/{name}, the
// single write path, and Stroma checks everything again.
//
// The pure parts (fill, wordsOf, inputOf, said, filterSpaces, people) are tested by node --test.

/** {node} and {field} of a template filled with the values told in words. */
export function fill(template, words) {
  return template.replace(/\{([a-z0-9_]+)\}/g, (_, f) => (words[f] ?? "—"));
}

/** A field's value in words: a space by its name, a person by their name, the top level for null. */
export function wordOf(field, value) {
  if (value === undefined || value === "") return undefined;
  if (field.type === "space") return value === null ? "the top level" : value.name;
  if (field.type === "person") return value.name || value.user;
  if (field.type === "choice") return field.options.find((o) => o.value === value)?.label ?? String(value);
  if (field.type === "toggle") return value ? "yes" : "no";
  if (field.type === "file") return value?.name;
  if (field.type === "secret") return undefined;
  return String(value);
}

/** The values in words, field by field. */
export function wordsOf(fields, values) {
  const out = {};
  for (const f of fields) {
    const w = wordOf(f, values[f.name]);
    if (w !== undefined) out[f.name] = w;
  }
  return out;
}

/** The input of the call: a space by its ID (null: the top level), a person by their Matrix ID. */
export function inputOf(fields, values) {
  const input = {};
  const missing = [];
  for (const f of fields) {
    if (f.type === "file" || f.shown) continue; // a file is uploaded first (app.js); a shown field is not sent
    const v = values[f.name];
    if (f.type === "toggle") {
      if (v !== undefined) input[f.name] = !!v;
      continue;
    }
    if (v === undefined || v === "" || (Array.isArray(v) && !v.length)) {
      if (!f.optional) missing.push(f.label ?? f.name);
      continue;
    }
    if (f.type === "space") input[f.name] = v === null ? null : v.id;
    else if (f.type === "person") input[f.name] = v.user;
    else if (f.type === "number") input[f.name] = Number(v);
    else if (f.type === "json") {
      try { input[f.name] = typeof v === "string" ? JSON.parse(v) : v; } catch { throw new Error((f.label ?? f.name) + ": not valid JSON"); }
    } else if (f.type === "list") input[f.name] = String(v).split(",").map((s) => s.trim()).filter(Boolean);
    else input[f.name] = v;
  }
  return { input, missing };
}

/** What Stroma says once it is done, in the same words as in the command center. */
export function said(action, fields, values) {
  const tpl = action.done;
  if (!tpl) return "Done: " + (action.label ?? action.name) + ".";
  return fill(tpl, wordsOf(fields, values));
}

/** The spaces matching a search (name or kind), with their ancestors kept so a match is seen in its place. */
export function filterSpaces(spaces, query, keep = () => true) {
  const q = (query ?? "").trim().toLowerCase();
  const kept = spaces.filter(keep);
  if (!q) return kept;
  const hit = new Set(kept.filter((s) => s.name.toLowerCase().includes(q) || (s.kind ?? "").toLowerCase().includes(q)).map((s) => s.id));
  const out = [];
  const stack = [];
  for (const s of kept) {
    while (stack.length && stack[stack.length - 1].depth >= s.depth) stack.pop();
    stack.push(s);
    if (hit.has(s.id)) for (const a of stack) if (!out.includes(a)) out.push(a);
  }
  return out;
}

/** The people of space.people; the person using the widget left out unless asked. */
export function people(output, me) {
  return (output?.people ?? [])
    .filter((p) => p.user !== me)
    .map((p) => ({ user: p.user, name: p.name || "", moderator: !!p.moderator }));
}

/** The roles of the default model; a model may name others (typed then). */
export const ROLES = [
  { value: "owner", label: "Owner", help: "Everything, including giving roles" },
  { value: "member", label: "Member", help: "Works there: writes, creates, runs actions" },
  { value: "guest", label: "Guest", help: "Sees and talks" },
];

/** The top-level space above a space, from the tree's rows (in order, with their depth). */
export function rootOf(spaces, s) {
  const i = spaces.findIndex((x) => x.id === s?.id);
  if (i < 0) return s;
  for (let j = i; j >= 0; j--) if ((spaces[j].depth ?? 0) === 0) return spaces[j];
  return s;
}

/** Whether a string is a Matrix user ID. */
export const isUserId = (s) => /^@[^:\s]+:[^\s]+$/.test(s ?? "");

/** A date in words, in the person's language and time zone. */
export const when = (ms) => (ms ? new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }) : "");

// The DOM pieces, in the widget only.

export const el = (tag, props = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "dataset") Object.assign(e.dataset, v);
    else if (k === "style" && typeof v === "string") e.setAttribute("style", v);
    else if (k.startsWith("aria") || k === "role") e.setAttribute(k === "role" ? "role" : "aria-" + k.slice(4).toLowerCase(), v);
    else e[k] = v;
  }
  for (const k of kids.flat()) if (k !== null && k !== undefined && k !== false && k !== "") e.append(k);
  return e;
};

/**
 * The kit of one action's screen. ctx: { session, action, spaces }.
 * Each field maker returns { name, type, label, optional, mount(values, changed) → Node }.
 */
export function kit(ctx) {
  const { session } = ctx;

  function wrap(f, control, help) {
    return el("div", { className: "field", dataset: { field: f.name } },
      el("label", { className: "label", htmlFor: control.id }, f.label, f.optional ? el("span", { className: "opt", textContent: " · optional" }) : null),
      control,
      help ? el("p", { className: "help", textContent: help }) : null);
  }

  /** A space, picked in the tree of the spaces the person sees. */
  function space(name, o = {}) {
    return {
      name, type: "space", label: o.label ?? "Space", optional: !!o.optional,
      mount(values, changed) {
        const box = el("div", { className: "tree-pick", id: "f-" + name });
        const search = el("input", { type: "search", className: "tree-search", placeholder: "Find a space", autocomplete: "off", ariaLabel: "Find a space" });
        const list = el("div", { className: "tree-rows", role: "radiogroup", ariaLabel: o.label ?? "Space" });
        const keep = o.archived === true ? (s) => s.archived_effective : o.archived === "any" ? () => true : (s) => !s.archived_effective;
        const draw = () => {
          list.replaceChildren();
          const rows = [];
          if (o.top) rows.push({ id: "-top-", name: o.top, depth: 0, kind: "", top: true });
          rows.push(...filterSpaces(ctx.spaces, search.value, (s) => keep(s) && (!o.filter || o.filter(s, values))));
          if (!rows.length) list.append(el("p", { className: "empty", textContent: search.value ? "No space matches." : (o.empty ?? "No space to choose here.") }));
          for (const s of rows) {
            const chosen = s.top ? values[name] === null : values[name]?.id === s.id;
            const row = el("button", { type: "button", className: "tree-row" + (chosen ? " chosen" : "") + (s.top ? " top" : ""), role: "radio", ariaChecked: String(chosen), dataset: { id: s.id } },
              el("span", { className: "rules", style: "--depth:" + s.depth }),
              el("span", { className: "name", textContent: s.name }),
              s.kind ? el("span", { className: "kind", textContent: s.kind }) : null);
            row.addEventListener("click", () => { values[name] = s.top ? null : s; changed(name); draw(); });
            list.append(row);
          }
        };
        search.addEventListener("input", draw);
        box.append(search, list);
        if (values[name] === undefined && o.initial) {
          const s = ctx.spaces.find(o.initial);
          if (s) { values[name] = s; queueMicrotask(() => changed(name)); }
        }
        draw();
        const node = wrap(this, box, o.help);
        if (o.filter) node.refresh = draw;
        return node;
      },
    };
  }

  /** A person: among those of a space (from: the field of that space), or typed as a Matrix ID. */
  function person(name, o = {}) {
    return {
      name, type: "person", label: o.label ?? "Person", optional: !!o.optional, from: o.from,
      mount(values, changed) {
        const box = el("div", { className: "people", id: "f-" + name });
        const list = el("div", { className: "people-rows", role: "radiogroup", ariaLabel: o.label ?? "Person" });
        const other = el("input", { type: "text", placeholder: "@someone:their.server", autocomplete: "off", ariaLabel: "Someone else: their Matrix ID" });
        let shown = [];
        let loadedFor;
        const draw = () => {
          list.replaceChildren();
          if (o.from && !values[o.from]) list.append(el("p", { className: "empty", textContent: "Choose the space first: its people show here." }));
          else if (o.from && !shown.length) list.append(el("p", { className: "empty", textContent: o.none ?? "Nobody else has a role there yet: type their Matrix ID below." }));
          for (const p of shown) {
            const chosen = values[name]?.user === p.user;
            const b = el("button", { type: "button", className: "person" + (chosen ? " chosen" : ""), role: "radio", ariaChecked: String(chosen), dataset: { user: p.user } },
              el("span", { className: "avatar", textContent: (p.name || p.user.slice(1)).slice(0, 1).toUpperCase(), ariaHidden: "true" }),
              el("span", { className: "pwho" }, el("span", { className: "pname", textContent: p.name || p.user }), p.name ? el("span", { className: "mxid", textContent: p.user }) : null));
            b.addEventListener("click", () => { values[name] = p; other.value = ""; other.classList.remove("bad"); changed(name); draw(); });
            list.append(b);
          }
        };
        const load = async () => {
          const chosen = o.from ? values[o.from] : null;
          const sp = chosen && o.root ? rootOf(ctx.spaces, chosen) : chosen;
          const key = sp?.id ?? null;
          if (key === loadedFor) return;
          loadedFor = key;
          shown = [];
          if (sp) {
            try {
              const out = await session.call("space.people", { node: sp.id });
              shown = people(out.output, o.includeMe ? null : session.userId);
            } catch { shown = []; }
          }
          draw();
        };
        other.addEventListener("input", () => {
          const v = other.value.trim();
          values[name] = isUserId(v) ? { user: v, name: "" } : undefined;
          other.classList.toggle("bad", !!v && !isUserId(v));
          changed(name);
          draw();
        });
        box.append(list, el("div", { className: "other" }, el("span", { className: "help", textContent: o.otherLabel ?? "Someone else:" }), other));
        draw();
        load();
        const node = wrap(this, box, o.help);
        node.refresh = load;
        return node;
      },
    };
  }

  /** A choice among a few, as buttons; options: [{ value, label, help }] or strings. */
  function choice(name, o = {}) {
    const norm = (list) => (list ?? []).map((x) => (typeof x === "string" ? { value: x, label: x } : x));
    const field = {
      name, type: "choice", label: o.label ?? name, optional: !!o.optional, options: norm(typeof o.options === "function" ? [] : o.options),
      mount(values, changed) {
        let options = field.options;
        if (values[name] === undefined && o.initial !== undefined) values[name] = o.initial;
        const row = el("div", { className: "choices", role: "radiogroup", id: "f-" + name, ariaLabel: o.label ?? name });
        const draw = () => {
          if (typeof o.options === "function") {
            options = field.options = norm(o.options(values));
            if (values[name] !== undefined && !options.some((x) => x.value === values[name])) { values[name] = undefined; queueMicrotask(() => changed(name)); }
          }
          row.replaceChildren();
          if (!options.length) row.append(el("p", { className: "empty", textContent: o.empty ?? "Nothing to choose yet." }));
          for (const x of options) {
            const chosen = values[name] === x.value;
            const b = el("button", { type: "button", className: "choice" + (chosen ? " chosen" : ""), role: "radio", ariaChecked: String(chosen), dataset: { value: String(x.value) } },
              el("span", { className: "c-label", textContent: x.label }),
              x.help ? el("span", { className: "c-help", textContent: x.help }) : null);
            b.addEventListener("click", () => { values[name] = values[name] === x.value && o.optional ? undefined : x.value; changed(name); draw(); });
            row.append(b);
          }
        };
        draw();
        const node = wrap(this, row, o.help);
        if (typeof o.options === "function") node.refresh = draw;
        return node;
      },
    };
    return field;
  }

  function input(type) {
    return (name, o = {}) => ({
      name, type, label: o.label ?? name, optional: !!o.optional, shown: !!o.shown,
      mount(values, changed) {
        const multi = type === "json" || o.multiline;
        const c = multi
          ? el("textarea", { rows: o.rows ?? 3, placeholder: o.placeholder ?? "", id: "f-" + name })
          : el("input", {
            type: type === "secret" ? "password" : type === "number" ? "number" : type === "email" ? "email" : "text",
            placeholder: o.placeholder ?? "", autocomplete: "off", id: "f-" + name,
          });
        if (values[name] !== undefined) c.value = typeof values[name] === "string" ? values[name] : JSON.stringify(values[name], null, 2);
        else if (o.initial !== undefined) { c.value = o.initial; values[name] = o.initial; }
        c.addEventListener("input", () => { values[name] = c.value; changed(name); });
        return wrap(this, c, o.help ?? (type === "secret" ? "A secret: sent to Stroma only, never written in a message." : ""));
      },
    });
  }

  function toggle(name, o = {}) {
    return {
      name, type: "toggle", label: o.label ?? name, optional: true,
      mount(values, changed) {
        const c = el("input", { type: "checkbox", id: "f-" + name, checked: !!(values[name] ?? o.initial) });
        values[name] = c.checked;
        c.addEventListener("change", () => { values[name] = c.checked; changed(name); });
        return el("div", { className: "field toggle", dataset: { field: name } }, el("label", { htmlFor: c.id }, c, " " + (o.label ?? name)), o.help ? el("p", { className: "help", textContent: o.help }) : null);
      },
    };
  }

  /** A zip of an action's folder (uploaded before the call: POST /action-packages, then its upload ID). */
  function file(name, o = {}) {
    return {
      name, type: "file", label: o.label ?? "Package", optional: !!o.optional,
      mount(values, changed) {
        const c = el("input", { type: "file", accept: ".zip,application/zip", id: "f-" + name });
        c.addEventListener("change", () => { values[name] = c.files?.[0]; changed(name); });
        return wrap(this, c, o.help ?? "The zip of the action's folder: action.toml, its input schema, a static widget. No code runs from it.");
      },
    };
  }

  /** A screen that runs the action: fields, the recap of what will happen, one button named by its verb. */
  function screen(o) {
    return { kind: "run", fields: o.fields ?? [], recap: o.recap, verb: o.verb ?? "Run", intro: o.intro, panel: o.panel, input: o.input, tone: o.tone };
  }

  /** A screen of its own (the approvals waiting for you…): mount() returns its content. */
  function custom(o) {
    return { kind: "custom", fields: [], mount: o.mount, intro: o.intro };
  }

  /** A screen that reads (the tree, a space, the flows…): runs at once and on each change of its fields. */
  function read(o) {
    return { kind: "read", fields: o.fields ?? [], render: o.render, input: o.input, intro: o.intro };
  }

  /** The kinds of spaces (GET /kinds): name → { label, root, children }. */
  let kindsCache;
  async function kinds() {
    if (!kindsCache) kindsCache = (await session.request("GET", "/kinds").catch(() => ({ kinds: {} }))).kinds ?? {};
    return kindsCache;
  }
  /** The kinds allowed under a space (or at the top), as choices. */
  function kindChoices(all, parent) {
    return Object.keys(all)
      .filter((n) => (parent ? (all[parent.kind]?.children ?? []).some((c) => c === "*" || c === n) : all[n].root))
      .map((n) => ({ value: n, label: all[n].label ?? n }));
  }

  return {
    space, person, choice, toggle, file, screen, read, custom, el, when, kinds, kindChoices, roles: ROLES,
    rootOf: (s) => rootOf(ctx.spaces, s),
    text: input("text"), email: input("email"), number: input("number"), json: input("json"), secret: input("secret"), list: input("list"),
    session, ctx,
  };
}
