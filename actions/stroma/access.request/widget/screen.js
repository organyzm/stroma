// SPDX-License-Identifier: Apache-2.0
// Its screen: ask for a right on a space.
export default function (k) {
  const options = [
    { value: "view", label: "See it", help: "Read and talk" },
    { value: "contribute", label: "Work there", help: "Create, write, run actions" },
    { value: "manage", label: "Manage it", help: "Move, rename, archive" },
  ];
  return k.screen({
    fields: [
      k.space("node", { label: "Space", archived: "any" }),
      k.choice("permission", { label: "What you need", options, initial: "contribute" }),
      k.text("reason", { label: "Why", optional: true, placeholder: "To comment on the mock-ups" }),
    ],
    recap: (v, w) => "The people who give roles in " + w.node + " will be told in their Impulse room that you ask to " + w.permission.toLowerCase() + ". Nothing is granted until one of them does.",
    verb: "Ask",
  });
}
