// SPDX-License-Identifier: Apache-2.0
// Its screen: an archived space to bring back.
export default function (k) {
  return k.screen({
    fields: [k.space("node", { label: "Archived space", archived: true, empty: "Nothing is archived." })],
    recap: (v, w) => w.node + " will come back in the tree, with its rooms.",
    verb: "Restore",
  });
}
