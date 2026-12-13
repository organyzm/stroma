// SPDX-License-Identifier: Apache-2.0
// Its screen in the Actions widget (stroma-18): name it, choose where in the tree, then its kind among those
// the model allows there.
export default async function (k) {
  const kinds = await k.kinds();
  const label = (n) => kinds[n]?.label ?? n;
  return k.screen({
    fields: [
      k.text("name", { label: "Name", placeholder: "Website redesign" }),
      k.space("parent", { label: "Where", top: "At the top: a new organisation", optional: true }),
      k.choice("kind", { label: "Kind", options: (v) => k.kindChoices(kinds, v.parent ?? null), empty: "No kind may go there: choose another place.",
        help: "What it is. The model says which kinds go where." }),
    ],
    recap: (v, w) => w.name + " (" + label(v.kind) + ") will be created " + (v.parent ? "under " + v.parent.name : "at the top") + ". The people with a role above it will see it.",
    verb: "Create",
  });
}
