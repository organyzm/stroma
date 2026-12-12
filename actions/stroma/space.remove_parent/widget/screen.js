// SPDX-License-Identifier: Apache-2.0
// Its screen: a space taken out of one of its places.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.space("parent", { label: "No longer under", filter: (s, v) => !v.node || s.id !== v.node.id }),
    ],
    recap: (v, w) => w.node + " will no longer appear under " + w.parent + ". It stays wherever else it is; Stroma refuses if it is its only place.",
    verb: "Remove",
  });
}
