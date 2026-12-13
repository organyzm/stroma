// SPDX-License-Identifier: Apache-2.0
// Its screen: add an action from the zip of its folder.
export default function (k) {
  return k.screen({
    intro: "A zip of the action's folder: action.toml, its input schema, a static widget. No code runs from it: the action is served by a capability or made of other actions.",
    fields: [k.space("node", { label: "Organisation", filter: (s) => (s.depth ?? 0) === 0 }), k.file("upload", { label: "Package" })],
    recap: (v, w) => w.upload + " will be checked and added to the actions of " + w.node + ". Owners then say who may launch it.",
    verb: "Add the action",
  });
}
