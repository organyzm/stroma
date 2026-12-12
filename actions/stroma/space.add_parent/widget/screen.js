// SPDX-License-Identifier: Apache-2.0
// Its screen: a space shown in a second place.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.space("parent", { label: "Also under", filter: (s, v) => !v.node || s.id !== v.node.id }),
    ],
    recap: (v, w) => w.node + " will also appear under " + w.parent + ", without leaving where it is. The people there will see it too.",
    verb: "Add",
  });
}
