// SPDX-License-Identifier: Apache-2.0
// Its screen: take back what you delegated to an agent.
export default function (k) {
  return k.screen({
    fields: [k.person("agent", { label: "Agent", otherLabel: "Its account:" })],
    recap: (v, w) => "Every delegation you gave to " + w.agent + " stops now.",
    verb: "Take back",
  });
}
