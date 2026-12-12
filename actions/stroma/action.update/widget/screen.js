// SPDX-License-Identifier: Apache-2.0
// Its screen: a new version of an action, from the zip of its folder.
export default function (k) {
  return k.screen({
    intro: "The same format as to add it. The actions of Stroma itself cannot be changed.",
    fields: [k.space("node", { label: "Organisation", filter: (s) => (s.depth ?? 0) === 0 }), k.file("upload", { label: "Package" })],
    recap: (v, w) => w.upload + " will replace the action it names, after the same checks.",
    verb: "Update the action",
  });
}
