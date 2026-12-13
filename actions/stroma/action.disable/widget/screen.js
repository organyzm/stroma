// SPDX-License-Identifier: Apache-2.0
// Its screen: turn off a capability's actions in a space.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where" }),
      k.text("capability", { label: "Capability", placeholder: "mail" }),
      k.text("instance", { label: "Installation", optional: true }),
    ],
    recap: (v, w) => "The actions of " + w.capability + " will no longer run in " + w.node + ".",
    verb: "Turn off",
  });
}
