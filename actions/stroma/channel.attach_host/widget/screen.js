// SPDX-License-Identifier: Apache-2.0
// Its screen: usually made by the installation's way back; by hand, the host and its proof (none for a host the
// operator installed the connector in himself).
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Organisation" }),
      k.text("channel", { label: "Channel" }),
      k.text("host", { label: "Host", help: "The server the connector was installed in." }),
      k.text("proof", { label: "Proof of the installation", optional: true }),
    ],
    recap: (v, w) => "Places made for spaces of " + w.node + " on " + v.channel + " will live in " + v.host + ".",
    verb: "Attach",
  });
}
