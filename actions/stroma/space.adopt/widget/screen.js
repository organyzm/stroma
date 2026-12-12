// SPDX-License-Identifier: Apache-2.0
// Its screen: bring an existing room into the organisation.
export default async function (k) {
  const kinds = await k.kinds();
  return k.screen({
    intro: "Paste the room's ID or address (Element: room settings, Advanced). Its history stays.",
    fields: [
      k.text("room", { label: "Room", placeholder: "!abc:server or #design:server" }),
      k.text("name", { label: "Name in the tree" }),
      k.space("parent", { label: "Where", top: "At the top", optional: true }),
      k.choice("kind", { label: "Kind", options: (v) => k.kindChoices(kinds, v.parent ?? null) }),
    ],
    recap: (v, w) => w.name + " will become a " + (kinds[v.kind]?.label ?? v.kind) + " " + (v.parent ? "under " + v.parent.name : "at the top") + ", with its room and its history.",
    verb: "Adopt",
  });
}
