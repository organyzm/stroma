// SPDX-License-Identifier: Apache-2.0
// Its screen: the space and its new name.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space to rename" }),
      k.text("name", { label: "New name" }),
      k.toggle("keep_slug", { label: "Keep its short address", help: "Its address in links (the slug) stays the same; old links work either way." }),
    ],
    recap: (v, w) => w.node + " will be called " + w.name + ".",
    verb: "Rename",
  });
}
