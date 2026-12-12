// SPDX-License-Identifier: Apache-2.0
// Its screen: turn on a capability's actions in a space.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where", help: "It holds there and below." }),
      k.text("capability", { label: "Capability", placeholder: "mail" }),
      k.text("instance", { label: "Installation", optional: true, help: "When several are installed side by side; default: the default one." }),
      k.json("settings", { label: "Settings", optional: true, help: "Readable settings, as JSON. Secrets go in the account (Set a shared account)." }),
    ],
    recap: (v, w) => "The actions of " + w.capability + " will be available in " + w.node + " and below.",
    verb: "Turn on",
  });
}
