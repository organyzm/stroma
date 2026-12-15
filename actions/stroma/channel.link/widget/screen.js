// SPDX-License-Identifier: Apache-2.0
// Its screen: the space, the channel and the outside place to connect to it.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.text("channel", { label: "Channel", help: "The id of one of the connector's accounts (e.g. discord)." }),
      k.text("place", { label: "Outside place", help: "Its ID in the service (a channel, a group). Usually simpler: write !connect in the place itself." }),
      k.text("place_name", { label: "Its name", optional: true }),
    ],
    recap: (v, w) => "What is written in " + (v.place_name || v.place) + " on " + v.channel + " will be written in " + w.node + ", and back; people there who are not linked take part as guests.",
    verb: "Connect",
  });
}
