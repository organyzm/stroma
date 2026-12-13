// SPDX-License-Identifier: Apache-2.0
// Its screen: what a new model would change, before changing it.
export default function (k) {
  return k.screen({
    fields: [k.text("model", { label: "The new model", multiline: true, rows: 10, help: "Its YAML text, or the name of a shipped one (stroma/default)." })],
    input: (i, v) => ({ model: v.model ?? "" }),
    recap: () => "Stroma will check this model and tell what it changes. Nothing changes yet.",
    verb: "Preview",
    after: (out) => k.el("pre", { className: "help", textContent: typeof out === "object" ? Object.entries(out).map(([key, val]) => key + ": " + (typeof val === "object" ? JSON.stringify(val) : val)).join("\n") : String(out) }),
  });
}
