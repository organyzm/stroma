// SPDX-License-Identifier: Apache-2.0
// Its screen: the tree, as you see it.
export default function (k) {
  return k.read({
    fields: [k.space("node", { label: "From", optional: true, help: "Leave empty for everything you see." })],
    render: (out) => {
      const rows = out.spaces ?? [];
      if (!rows.length) return k.el("p", { className: "empty", textContent: "Nothing to show yet: you have no role in any space." });
      return k.el("ul", { className: "tree-view" }, rows.map((s) => k.el("li", {},
        k.el("span", { className: "rules", style: "--depth:" + (s.depth ?? 0) }),
        k.el("span", { textContent: s.name }),
        k.el("span", { className: "kind", textContent: s.kind }),
        s.archived ? k.el("span", { className: "tag", textContent: "archived" }) : null)));
    },
  });
}
