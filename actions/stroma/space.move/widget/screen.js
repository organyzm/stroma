// SPDX-License-Identifier: Apache-2.0
// Its screen: the space to move, then its new place in the same tree.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space to move" }),
      k.space("to", { label: "New place", top: "The top level", filter: (s, v) => !v.node || s.id !== v.node.id }),
      k.space("from", { label: "From which parent", optional: true, help: "Only when it has several parents: the one it leaves." }),
    ],
    recap: (v, w) => w.node + " and everything below it will move under " + w.to + ". Its rooms keep their addresses and their history; who sees it follows its new place.",
    verb: "Move",
  });
}
