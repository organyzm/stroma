// SPDX-License-Identifier: Apache-2.0
// Its screen: install on another space a capability as it holds here (its account follows on the server).
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "From" }),
      k.text("capability", { label: "Capability", placeholder: "mail" }),
      k.text("instance", { label: "Installation", optional: true }),
      k.space("to", { label: "To" }),
    ],
    recap: (v, w) => w.capability + " will hold in " + w.to + " as in " + w.node + ", with its settings and its account (sealed again by Stroma, never shown).",
    verb: "Copy",
  });
}
