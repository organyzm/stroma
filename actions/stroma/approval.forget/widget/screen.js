// SPDX-License-Identifier: Apache-2.0
// Its screen: what you allowed your agent for good (GET /approvals/always), each with "Ask me again".
export default function (k) {
  return k.custom({
    intro: "What your agent does without asking you again (\"always allow here\"). Take one back and it asks you again.",
    mount(ctx) {
      const box = k.el("div", { className: "cards", id: "always" });
      const load = async () => {
        box.replaceChildren(k.el("p", { className: "empty", textContent: "Loading…" }));
        let list = [];
        try { list = (await k.session.request("GET", "/approvals/always")).always ?? []; } catch (e) { box.replaceChildren(k.el("p", { className: "result error", textContent: "⛔ " + e.message })); return; }
        box.replaceChildren();
        if (!list.length) box.append(k.el("p", { className: "empty", textContent: "Nothing allowed for good." }));
        for (const a of list) {
          const said = k.el("p", { className: "help" });
          const forget = async () => {
            try {
              await k.session.call("approval.forget", { id: a.id });
              said.textContent = "✅ Your agent will ask you again.";
              setTimeout(load, 800);
            } catch (e) { said.textContent = "⛔ " + e.message; }
          };
          box.append(k.el("article", { className: "card", dataset: { always: a.id } },
            k.el("h3", { textContent: (a.label ?? a.action) + (a.node_name ? " in " + a.node_name : "") }),
            k.el("p", { textContent: "Since " + k.when(a.at_ms) + "." }),
            k.el("div", { className: "row" },
              k.el("button", { type: "button", className: "ghost", textContent: "Ask me again", onclick: forget })),
            said));
        }
      };
      load();
      return box;
    },
  });
}
