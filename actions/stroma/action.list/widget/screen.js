// SPDX-License-Identifier: Apache-2.0
// Its screen: the actions you may launch, as a catalog.
export default function (k) {
  return k.read({
    fields: [k.choice("category", { label: "Show", options: [{ value: "main", label: "Everyday" }, { value: "expert", label: "With the expert ones" }, { value: "all", label: "All, even Stroma's own" }], initial: "main" })],
    render: (out) => k.el("div", { className: "cards" }, (out.actions ?? []).map((a) => k.el("article", { className: "card" },
      k.el("h3", {}, (a.label ?? a.name) + "  ", k.el("code", { textContent: "!" + (a.command ?? a.name) })),
      k.el("p", { className: "help", textContent: a.summary ?? "" })))),
  });
}
