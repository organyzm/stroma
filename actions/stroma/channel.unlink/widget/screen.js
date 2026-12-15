// SPDX-License-Identifier: Apache-2.0
// Its screen: the space whose outside places are disconnected.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.text("channel", { label: "Only this channel", optional: true }),
    ],
    recap: (v, w) => "The outside places connected to " + w.node + (v.channel ? " on " + v.channel : "") + " are disconnected: both sides are told, nothing is copied any more.",
    verb: "Disconnect",
  });
}
