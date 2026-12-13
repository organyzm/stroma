// SPDX-License-Identifier: AGPL-3.0-or-later
// The generic form of an action, from its input schema (pure functions, tested by node --test).
// The same rules as the thread of the command center: a choice is a list, a space is picked among those the person
// sees, a secret is a password field (sent to the API only, never in a message), a package is a file.

/** The types a JSON Schema property allows. */
export function typesOf(s = {}) {
  const t = Array.isArray(s.type) ? [...s.type] : s.type ? [s.type] : [];
  for (const k of ["anyOf", "oneOf"]) for (const alt of s[k] ?? []) t.push(...typesOf(alt));
  return t;
}

/** One field of the form: how it is entered. */
export function fieldOf(action, name) {
  const s = action.input_schema?.properties?.[name] ?? {};
  const required = (action.input_schema?.required ?? []).includes(name);
  const types = typesOf(s);
  const target = (action.input_schema?.["x-stroma"]?.targets ?? action.targets ?? []).some((t) => t.field === name);
  let input = "text";
  if (s.writeOnly) input = "secret";
  else if (name === "upload" && action.name.startsWith("action.")) input = "package";
  else if (target) input = "space";
  else if (Array.isArray(s.enum)) input = "choice";
  else if (types.includes("boolean")) input = "boolean";
  else if (types.includes("integer") || types.includes("number")) input = "number";
  else if (types.includes("object") || types.includes("array")) input = "json";
  return {
    name, required, input,
    label: s.title ?? name,
    help: s.description ?? "",
    options: Array.isArray(s.enum) ? s.enum.filter((v) => v !== null) : [],
    nullable: types.includes("null") || (Array.isArray(s.enum) && s.enum.includes(null)),
    integer: types.includes("integer"),
  };
}

/** The fields of an action: the required ones first, in the schema's order. */
export function fieldsOf(action) {
  const props = Object.keys(action.input_schema?.properties ?? {});
  const req = action.input_schema?.required ?? [];
  return [...req.filter((n) => props.includes(n)), ...props.filter((n) => !req.includes(n))].map((n) => fieldOf(action, n));
}

/** The input from the values typed (strings, a boolean for a checkbox); an empty optional field is left out. */
export function inputOf(fields, values) {
  const input = {};
  const missing = [];
  for (const f of fields) {
    const v = values[f.name];
    if (f.input === "boolean") { if (v !== undefined) input[f.name] = !!v; continue; }
    if (v === undefined || v === "") {
      if (f.required) missing.push(f.name);
      continue;
    }
    if (f.input === "space" && v === "-top-") input[f.name] = null;
    else if (f.input === "number") input[f.name] = f.integer ? parseInt(v, 10) : Number(v);
    else if (f.input === "json") {
      try { input[f.name] = JSON.parse(v); } catch { throw new Error(f.name + ": not valid JSON"); }
    } else input[f.name] = v;
  }
  return { input, missing };
}

/** The command that does the same in the command center. */
export function commandOf(action, input) {
  const word = action.command ?? action.name;
  const parts = Object.entries(input)
    .filter(([k]) => !(action.input_schema?.properties?.[k]?.writeOnly))
    .map(([k, v]) => k + "=" + (typeof v === "string" ? (/\s/.test(v) ? JSON.stringify(v) : v) : JSON.stringify(v)));
  return "!" + (parts.length ? action.name : word) + (parts.length ? " " + parts.join(" ") : "");
}

/** The actions offered: main first, then expert; never the internal ones. */
export function offered(actions, { expert = false, query = "" } = {}) {
  const q = query.trim().toLowerCase();
  return actions
    .filter((a) => a.category === "main" || (expert && a.category === "expert"))
    .filter((a) => !q || [a.name, a.label, a.command, a.summary, ...(a.aliases ?? [])].some((s) => (s ?? "").toLowerCase().includes(q)))
    .sort((a, b) => (a.category === b.category ? (a.label ?? a.command ?? a.name).localeCompare(b.label ?? b.command ?? b.name) : a.category === "main" ? -1 : 1));
}
