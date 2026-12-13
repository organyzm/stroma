// SPDX-License-Identifier: Apache-2.0
// Its screen: the space and its new kind.
export default async function (k) {
  const kinds = await k.kinds();
  const label = (n) => kinds[n]?.label ?? n;
  return k.screen({
    fields: [
      k.space("node", { label: "Space" }),
      k.choice("kind", { label: "New kind", options: (v) => Object.keys(kinds).filter((n) => !v.node || n !== v.node.kind).map((n) => ({ value: n, label: label(n) })) }),
    ],
    recap: (v, w) => w.node + " will become a " + label(v.kind) + ". Stroma refuses it if the spaces around it do not allow that kind.",
    verb: "Change the kind",
  });
}
