// SPDX-License-Identifier: Apache-2.0
// Its screen: the requests waiting for your decision (GET /approvals), each with Approve and Reject.
export default function (k) {
  return k.custom({
    intro: "What waits for you. The same requests are in your Impulse room, where a poll answers them too.",
    mount(ctx) {
      const box = k.el("div", { className: "cards", id: "approvals" });
      const load = async () => {
        box.replaceChildren(k.el("p", { className: "empty", textContent: "Loading…" }));
        let list = [];
        try { list = (await k.session.request("GET", "/approvals")).approvals ?? []; } catch (e) { box.replaceChildren(k.el("p", { className: "result error", textContent: "⛔ " + e.message })); return; }
        const actions = await k.session.actions();
        const label = (n) => actions.find((a) => a.name === n)?.label ?? n;
        const space = (id) => ctx.spaces.find((s) => s.id === id)?.name ?? id;
        box.replaceChildren();
        if (!list.length) box.append(k.el("p", { className: "empty", textContent: "Nothing waits for you." }));
        for (const h of list) {
          const note = k.el("input", { type: "text", placeholder: "A note for them (optional)", ariaLabel: "Note" });
          const said = k.el("p", { className: "help" });
          const decide = async (decision) => {
            try {
              const input = { call: h.call_id, decision };
              if (note.value.trim()) input.note = note.value.trim();
              await k.session.call("approval.decide", input);
              said.textContent = decision === "approve" ? "✅ Approved." : "⛔ Rejected.";
              setTimeout(load, 800);
            } catch (e) { said.textContent = "⛔ " + e.message; }
          };
          const own = h.actor?.user === k.session.userId;
          box.append(k.el("article", { className: "card", dataset: { call: h.call_id } },
            k.el("h3", { textContent: label(h.action) + (h.node ? " in " + space(h.node) : "") }),
            k.el("p", { textContent: (own ? "You asked" : (h.actor?.agent ? "An agent of " + h.actor.user + " asks" : h.actor?.user + " asks")) + ". Until " + k.when(h.expires_at_ms) + "." }),
            k.el("p", { className: "help", textContent: Object.entries(h.input ?? {}).filter(([, v]) => typeof v !== "object").map(([f, v]) => f + ": " + (ctx.spaces.find((s) => s.id === v)?.name ?? v)).join(", ") }),
            k.el("div", { className: "row" },
              k.el("button", { type: "button", className: "go", textContent: own ? "Confirm" : "Approve", onclick: () => decide("approve") }),
              k.el("button", { type: "button", className: "ghost", textContent: "Reject", onclick: () => decide("reject") }),
              note),
            said));
        }
      };
      load();
      return box;
    },
  });
}
