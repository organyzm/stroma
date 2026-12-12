// SPDX-License-Identifier: Apache-2.0
// Its screen: who is in a space.
export default function (k) {
  return k.read({
    fields: [k.space("node", { label: "Space" })],
    render: (out) => {
      const people = out.people ?? [];
      if (!people.length) return k.el("p", { className: "empty", textContent: "Nobody has a role in " + out.name + " yet." });
      return k.el("div", { className: "people-rows" }, people.map((p) => k.el("span", { className: "person" },
        k.el("span", { className: "avatar", textContent: (p.name || p.user.slice(1)).slice(0, 1).toUpperCase() }),
        k.el("span", { className: "pwho" }, k.el("span", { className: "pname", textContent: (p.name || p.user) + (p.moderator ? " · moderator" : "") }), p.name ? k.el("span", { className: "mxid", textContent: p.user }) : null))));
    },
  });
}
