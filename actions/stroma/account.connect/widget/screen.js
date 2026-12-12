// SPDX-License-Identifier: Apache-2.0
// Its screen: connect your own account to a capability (a secret: sent to Stroma only).
export default function (k) {
  return k.screen({
    fields: [
      k.text("capability", { label: "Capability", placeholder: "github" }),
      k.json("account", { label: "Your account", help: "Its fields as JSON. A secret: sealed by Stroma, never shown again, never in a message." }),
    ],
    recap: (v, w) => w.capability + " will act with your own account when you run its actions.",
    verb: "Connect",
  });
}
