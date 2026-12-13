// SPDX-License-Identifier: Apache-2.0
// Its screen: one space in detail.
export default function (k) {
  return k.read({
    fields: [k.space("node", { label: "Space", archived: "any" })],
    render: (out) => k.el("div", {},
      k.el("h2", { textContent: out.name }),
      out.description ? k.el("p", { textContent: out.description }) : null,
      k.el("dl", { className: "facts" },
        k.el("dt", { textContent: "Kind" }), k.el("dd", { textContent: out.kind }),
        k.el("dt", { textContent: "Under" }), k.el("dd", { textContent: (out.parents ?? []).map((p) => p.name).join(", ") || "the top level" }),
        k.el("dt", { textContent: "Below" }), k.el("dd", { textContent: (out.children ?? []).map((c) => c.name).join(", ") || "nothing" }),
        k.el("dt", { textContent: "Room" }), k.el("dd", {}, out.room ? k.el("a", { href: "https://matrix.to/#/" + out.room, target: "_blank", rel: "noopener", textContent: "Open in Element" }) : "none yet"),
        k.el("dt", { textContent: "Address" }), k.el("dd", {}, k.el("code", { textContent: out.id })),
        out.archived ? k.el("dt", { textContent: "State" }) : null, out.archived ? k.el("dd", { textContent: "archived" }) : null)),
  });
}
