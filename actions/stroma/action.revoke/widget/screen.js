// SPDX-License-Identifier: Apache-2.0
// Its screen: remove an action that was added (never one of Stroma's).
export default async function (k) {
  const added = (await k.session.actions()).filter((a) => !a.socle && a.category !== "internal");
  return k.screen({
    fields: [
      k.space("node", { label: "Organisation", filter: (s) => (s.depth ?? 0) === 0 }),
      k.choice("action", { label: "Action", options: added.map((a) => ({ value: a.name, label: a.label ?? a.name, help: "!" + (a.command ?? a.name) })), empty: "No action was added: only Stroma's, which stay." }),
    ],
    recap: (v, w) => w.action + " will be removed. Stroma warns you if other actions call it.",
    verb: "Remove the action",
  });
}
