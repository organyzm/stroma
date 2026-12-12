// SPDX-License-Identifier: Apache-2.0
// Its screen: the shared account a capability uses in a space (a secret: sent to Stroma only).
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where" }),
      k.text("capability", { label: "Capability", placeholder: "mail" }),
      k.text("instance", { label: "Installation", optional: true }),
      k.json("account", { label: "Account", help: "Its fields as JSON. A secret: sealed by Stroma, never shown again, never in a message." }),
    ],
    recap: (v, w) => w.capability + " will use this account in " + w.node + " and below. Nobody will read it back, not even you.",
    verb: "Save the account",
  });
}
