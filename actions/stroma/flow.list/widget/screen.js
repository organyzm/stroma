// SPDX-License-Identifier: Apache-2.0
// Its screen: what Stroma does by itself, each flow with Start or Stop.
export default function (k) {
  return k.read({
    render: (out, ctx) => {
      const flows = out.flows ?? [];
      const toggle = async (f) => {
        try { await k.session.call(f.on ? "flow.disable" : "flow.enable", { name: f.name }); } catch (e) { alert(e.message); }
        ctx.reload();
      };
      return k.el("div", { className: "cards" }, flows.map((f) => k.el("article", { className: "card", dataset: { flow: f.name } },
        k.el("h3", { textContent: f.name + (f.on ? "" : " (stopped)") }),
        f.summary ? k.el("p", { textContent: f.summary }) : null,
        k.el("p", { className: "help", textContent: "When: " + JSON.stringify(f.triggers ?? []).replace(/[{}"\[\]]/g, " ").replace(/\s+/g, " ").trim() + ". Runs: " + (f.actions ?? []).join(", ") + "." }),
        k.el("div", { className: "row" }, k.el("button", { type: "button", className: "ghost", textContent: f.on ? "Stop" : "Start", onclick: () => toggle(f) })))));
    },
  });
}
