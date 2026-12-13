// SPDX-License-Identifier: AGPL-3.0-or-later
// The kit's pure parts, and every screen of the socle built against a fake kit (no DOM): each one declares its
// fields with the action's input names, says what will happen in words, and never shows an identifier.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { fill, filterSpaces, inputOf, people, rootOf, said, wordsOf } from "../kit.js";

const here = dirname(fileURLToPath(import.meta.url));
const socle = join(here, "../../../actions/stroma");

const spaces = [
  { id: "acme~k1", name: "Acme Studio", kind: "organisation", depth: 0 },
  { id: "clients~k2", name: "Clients", kind: "folder", depth: 1 },
  { id: "dupont~k3", name: "Dupont Bakery", kind: "project", depth: 2 },
  { id: "beta~k4", name: "Beta", kind: "project", depth: 1 },
];

test("values in words, input by IDs", () => {
  const fields = [{ name: "node", type: "space" }, { name: "to", type: "space" }, { name: "user", type: "person" }, { name: "pw", type: "secret" }];
  const v = { node: spaces[2], to: null, user: { user: "@tom:acme.example", name: "Tom" }, pw: "s3cr3t" };
  assert.deepEqual(wordsOf(fields, v), { node: "Dupont Bakery", to: "the top level", user: "Tom" });
  assert.deepEqual(inputOf(fields, v).input, { node: "dupont~k3", to: null, user: "@tom:acme.example", pw: "s3cr3t" });
  assert.deepEqual(inputOf(fields, {}).missing, ["node", "to", "user", "pw"]);
  assert.equal(fill("{node} moved under {to}.", wordsOf(fields, v)), "Dupont Bakery moved under the top level.");
  assert.equal(said({ name: "space.move", done: "{node} moved under {to}." }, fields, v), "Dupont Bakery moved under the top level.");
  assert.equal(said({ name: "x.y", label: "Do it" }, fields, v), "Done: Do it.");
});

test("a search keeps the ancestors of a match; the root of a space", () => {
  assert.deepEqual(filterSpaces(spaces, "dupont").map((s) => s.name), ["Acme Studio", "Clients", "Dupont Bakery"]);
  assert.deepEqual(filterSpaces(spaces, "").length, 4);
  assert.equal(rootOf(spaces, spaces[2]).name, "Acme Studio");
  assert.deepEqual(people({ people: [{ user: "@me:x" }, { user: "@tom:x", name: "Tom" }] }, "@me:x"), [{ user: "@tom:x", name: "Tom", moderator: false }]);
});

// A fake kit: records the fields, runs the recap on sample values.
function fakeKit() {
  const field = (type) => (name, o = {}) => ({ name, type, label: o.label ?? name, optional: !!o.optional, o,
    options: type === "choice" ? (typeof o.options === "function" ? [] : (o.options ?? []).map((x) => (typeof x === "string" ? { value: x, label: x } : x))) : undefined });
  const k = {
    space: field("space"), person: field("person"), choice: field("choice"), toggle: field("toggle"), file: field("file"),
    text: field("text"), email: field("email"), number: field("number"), json: field("json"), secret: field("secret"), list: field("list"),
    screen: (o) => ({ kind: "run", ...o }), read: (o) => ({ kind: "read", ...o }), custom: (o) => ({ kind: "custom", ...o }),
    el: () => ({}), when: () => "", roles: [{ value: "member", label: "Member" }],
    kinds: async () => ({ project: { label: "Project", root: true, children: ["*"] } }), kindChoices: () => [{ value: "project", label: "Project" }],
    rootOf: (s) => s,
    session: { userId: "@me:x", actions: async () => [], call: async () => ({ output: { flows: [{ name: "news", on: true }] } }), request: async () => ({}) },
  };
  return k;
}

const sample = (f) => ({ space: spaces[2], person: { user: "@tom:acme.example", name: "Tom" }, choice: f.options?.[0]?.value ?? "x",
  toggle: true, file: { name: "quotes.zip" }, text: "Homepage", email: "a@b.example", number: 3, json: "{}", secret: "s", list: "a.b" }[f.type]);

for (const id of readdirSync(socle).sort()) {
  const toml = readFileSync(join(socle, id, "action.toml"), "utf8");
  if (/\ncategory = "internal"/.test(toml)) continue;
  test("the screen of " + id, async () => {
    const path = join(socle, id, "widget/screen.js");
    assert.ok(existsSync(path), "actions/stroma/" + id + "/widget/screen.js");
    const schema = JSON.parse(readFileSync(join(socle, id, "input.schema.json"), "utf8"));
    const mod = await import(pathToFileURL(path).href);
    const s = await mod.default(fakeKit(), { name: id });
    assert.ok(["run", "read", "custom"].includes(s.kind), id);
    for (const f of s.fields ?? []) assert.ok(f.name in (schema.properties ?? {}), id + ": " + f.name + " is an input field");
    for (const r of schema.required ?? []) {
      if (s.kind === "custom") break;
      assert.ok((s.fields ?? []).some((f) => f.name === r) || s.input, id + ": the required " + r + " is asked");
    }
    if (s.kind === "run") {
      assert.ok(s.verb && s.verb !== "Run", id + ": its button says its verb");
      const v = {};
      for (const f of s.fields) v[f.name] = sample(f);
      const text = s.recap(v, wordsOf(s.fields, v));
      assert.ok(text && !/undefined|\[object|~k3|@tom/.test(text), id + ": " + text);
    }
  });
}
