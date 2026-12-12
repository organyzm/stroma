// SPDX-License-Identifier: Apache-2.0
// Its screen: the space and a few lines about it.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.text("description", { label: "Description", multiline: true, rows: 4, help: "Plain text, at most 1000 characters. Empty removes it." }),
    ],
    input: (i, v) => ({ ...i, description: v.description ?? "" }),
    recap: (v, w) => (v.description ? "The description of " + w.node + " will read: " + v.description.slice(0, 140) : "The description of " + w.node + " will be removed."),
    verb: "Save",
  });
}
