// SPDX-License-Identifier: Apache-2.0
// Its screen: the host no longer used for new places.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Organisation" }),
      k.text("channel", { label: "Channel" }),
      k.text("host", { label: "Host" }),
    ],
    recap: (v, w) => "No new place of " + v.channel + " will be made in " + v.host + " for " + w.node + "; places already connected stay.",
    verb: "Detach",
  });
}
