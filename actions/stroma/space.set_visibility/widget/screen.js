// SPDX-License-Identifier: Apache-2.0
// Its screen: the space and who sees it.
export default function (k) {
  const options = [
    { value: "private", label: "Private", help: "Only the people with a role there" },
    { value: "internal", label: "Internal", help: "Everyone in the organisation" },
    { value: "public", label: "Public", help: "Anyone may find it" },
  ];
  return k.screen({
    fields: [k.space("node", { label: "Space" }), k.choice("visibility", { label: "Who sees it", options })],
    recap: (v, w) => w.node + " will be " + w.visibility.toLowerCase() + ": " + options.find((o) => o.value === v.visibility).help.toLowerCase() + ".",
    verb: "Change",
  });
}
