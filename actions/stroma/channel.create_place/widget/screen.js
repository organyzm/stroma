// SPDX-License-Identifier: Apache-2.0
// Its screen: the space and the channel where a place is made for it.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.text("channel", { label: "Channel", help: "The id of one of the connector's accounts (e.g. discord)." }),
      k.text("name", { label: "Name of the place", optional: true }),
    ],
    recap: (v, w) => "A place on " + v.channel + " is made for " + w.node + " and connected to it; where the service allows it, only the linked members of the space see it.",
    verb: "Create",
  });
}
