// SPDX-License-Identifier: AGPL-3.0-or-later
import test from "node:test";
import assert from "node:assert/strict";
import { commandOf, fieldsOf, inputOf, offered } from "../form.js";

const create = {
  name: "space.create", command: "create", category: "main", summary: "Create a space",
  input_schema: {
    type: "object", required: ["kind", "name"],
    properties: { kind: { type: "string" }, name: { type: "string" }, parent: { type: ["string", "null"] } },
    "x-stroma": { targets: [{ role: "parent", field: "parent", permission: "contribute" }] },
  },
};
const acct = {
  name: "account.set", command: "account", category: "expert", summary: "Set an account",
  input_schema: { type: "object", required: ["node", "account"], properties: {
    node: { type: "string" }, mode: { enum: ["smtp", "api"] }, account: { type: "object", writeOnly: true } },
    "x-stroma": { targets: [{ role: "node", field: "node", permission: "manage" }] } },
};

test("fields come from the schema: required first, spaces, choices, secrets", () => {
  const f = fieldsOf(create);
  assert.deepEqual(f.map((x) => [x.name, x.input, x.required]), [["kind", "text", true], ["name", "text", true], ["parent", "space", false]]);
  assert.equal(f[2].nullable, true);
  const g = fieldsOf(acct);
  assert.deepEqual(g.map((x) => x.input), ["space", "secret", "choice"]);
});

test("the input leaves out empty optional fields and says what is missing", () => {
  const f = fieldsOf(create);
  assert.deepEqual(inputOf(f, { kind: "project", name: "Homepage", parent: "-top-" }), { input: { kind: "project", name: "Homepage", parent: null }, missing: [] });
  assert.deepEqual(inputOf(f, { kind: "project", name: "" }).missing, ["name"]);
});

test("the command never shows a secret; internal actions are not offered", () => {
  assert.equal(commandOf(acct, { node: "acme~ab12cd", account: { key: "x" } }), "!account.set node=acme~ab12cd");
  const list = offered([create, acct, { name: "member.accept", category: "internal" }], { expert: true });
  assert.deepEqual(list.map((a) => a.name), ["space.create", "account.set"]);
  assert.deepEqual(offered([create, acct]).map((a) => a.name), ["space.create"]);
});
