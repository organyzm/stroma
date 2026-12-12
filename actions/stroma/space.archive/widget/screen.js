// SPDX-License-Identifier: Apache-2.0
// Its screen: the space to archive.
export default function (k) {
  return k.screen({
    fields: [k.space("node", { label: "Space to archive" })],
    recap: (v, w) => w.node + " and everything below it will be archived: hidden from the tree, rooms kept read-only. You can restore it later.",
    verb: "Archive",
  });
}
