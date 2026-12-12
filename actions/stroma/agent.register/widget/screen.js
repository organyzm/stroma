// SPDX-License-Identifier: Apache-2.0
// Its screen: declare this account an agent.
export default function (k) {
  return k.screen({
    fields: [k.text("note", { label: "What this agent is", optional: true, placeholder: "Tom's assistant for tickets" })],
    recap: () => "This account will be an agent: it never approves anything, and acts for someone only when they delegate to it.",
    verb: "Declare",
  });
}
