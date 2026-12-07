// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { allowedKinds, canDrop, canOpen, describeChange, subtreeKeys, widgetParams } from "../model.js";

const kinds = {
  kinds: {
    organization: { room: "space", hydrate: "always", root: true, children: ["folder", "project"] },
    folder: { room: "space", hydrate: "never", children: ["folder", "project"] },
    project: { room: "space", hydrate: "always", children: ["project", "task"] },
    task: { room: "room", hydrate: "on_demand", children: ["task"] },
    any: { room: "space", hydrate: "never", children: ["*"] },
  },
};

const rows = [
  { key: "a", id: "acme~a", kind: "organization", depth: 0, parent: null, parents: [] },
  { key: "c", id: "clients~c", kind: "folder", depth: 1, parent: "acme~a", parents: ["acme~a"] },
  { key: "d", id: "dupont~d", kind: "project", depth: 2, parent: "clients~c", parents: ["clients~c"] },
  { key: "t", id: "header~t", kind: "task", depth: 3, parent: "dupont~d", parents: ["dupont~d"] },
  { key: "b", id: "beta~b", kind: "organization", depth: 0, parent: null, parents: [] },
];

test("package declares its license", async () => {
  const pkg = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(pkg.license, "AGPL-3.0-or-later");
});

test("kinds allowed under a parent, roots at the top", () => {
  assert.deepEqual(allowedKinds(kinds, null), ["organization"]);
  assert.deepEqual(allowedKinds(kinds, "project"), ["project", "task"]);
  assert.equal(allowedKinds(kinds, "any").length, 5);
  assert.equal(canOpen(kinds, "folder"), false);
  assert.equal(canOpen(kinds, "task"), true);
});

test("drop rules: no cycle, no same parent, kinds respected", () => {
  assert.deepEqual([...subtreeKeys(rows, 1)], ["d", "t"]);
  assert.equal(canDrop(rows, 3, 4, kinds), false, "a task cannot sit directly under an organization here");
  assert.equal(canDrop(rows, 1, 4, kinds), true, "Clients under Beta");
  assert.equal(canDrop(rows, 1, 3, kinds), false, "Clients under its own task: a cycle");
  assert.equal(canDrop(rows, 2, 1, kinds), false, "already its parent");
  assert.equal(canDrop(rows, 0, 0, kinds), false);
});

test("previews are told in words", () => {
  const names = new Map([["d", "Dupont"], ["c", "Clients"], ["b", "Beta"]]);
  assert.equal(
    describeChange({ type: "node.moved", key: "d", from: "c", to: "b", subtree: 3 }, names),
    "Dupont moves from Clients to Beta with 3 space(s) below; rooms keep their IDs",
  );
  assert.equal(describeChange({ type: "node.moved", key: "d", from: "c", to: null, subtree: 0 }, names),
    "Dupont moves from Clients to the top level; rooms keep their IDs");
});

test("widget parameters ignore unfilled template variables", () => {
  const p = widgetParams("?node=$matrix_room_id&widgetId=w1&parentUrl=https%3A%2F%2Felement.example");
  assert.equal(p.node, null);
  assert.equal(p.widgetId, "w1");
  assert.equal(widgetParams("?node=k3x9z2").node, "k3x9z2");
});
