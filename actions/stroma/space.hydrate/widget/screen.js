// SPDX-License-Identifier: Apache-2.0
// Its screen: open the room of a space that has none yet.
export default function (k) {
  return k.screen({
    fields: [k.space("node", { label: "Space" })],
    recap: (v, w) => "The room of " + w.node + " will be created now, and its people invited.",
    verb: "Open its room",
  });
}
