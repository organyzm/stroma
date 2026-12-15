// SPDX-License-Identifier: Apache-2.0
// Its screen: unlink your outside account.
export default function (k) {
  return k.screen({
    fields: [k.text("channel", { label: "Channel", help: "The id of one of the connector's accounts (e.g. discord)." })],
    recap: (v) => "Your account of " + v.channel + " is unlinked: its session in your devices is closed, it no longer writes in your name.",
    verb: "Unlink",
  });
}
