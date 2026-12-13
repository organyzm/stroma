// SPDX-License-Identifier: Apache-2.0
// Its screen: let an agent act for you, in a space, for some actions, for a while.
export default function (k) {
  return k.screen({
    intro: "Your agent never gets more than you have, and never approves anything.",
    fields: [
      k.person("agent", { label: "Agent", otherLabel: "Its account:" }),
      k.space("node", { label: "Where", help: "It may act there and below." }),
      k.list("actions", { label: "Which actions", placeholder: "space.create, tickets.*", help: "Their names, separated by commas; tickets.* means every action of tickets." }),
      k.choice("duration", { label: "For", options: [{ value: "1d", label: "A day" }, { value: "7d", label: "A week" }, { value: "30d", label: "A month" }, { value: "90d", label: "Three months" }], initial: "30d" }),
      k.text("note", { label: "What for", optional: true }),
    ],
    recap: (v, w) => w.agent + " may run " + w.actions + " for you in " + w.node + ", for " + w.duration.toLowerCase() + ". Stroma asks you to confirm from your own device.",
    verb: "Delegate",
  });
}
