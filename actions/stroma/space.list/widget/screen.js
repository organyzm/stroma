// SPDX-License-Identifier: Apache-2.0
// Its screen: the spaces right below one (or the top ones).
export default function (k) {
  return k.read({
    fields: [k.space("node", { label: "Below", optional: true, help: "Leave empty for the top spaces." })],
    render: (out) => {
      const rows = out.spaces ?? [];
      if (!rows.length) return k.el("p", { className: "empty", textContent: "No space here that you see." });
      return k.el("ul", { className: "tree-view" }, rows.map((s) => k.el("li", {}, k.el("span", { textContent: s.name }), k.el("span", { className: "kind", textContent: s.kind }))));
    },
  });
}
