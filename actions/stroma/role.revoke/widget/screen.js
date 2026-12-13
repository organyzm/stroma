// SPDX-License-Identifier: Apache-2.0
// Its screen: where, and whose role there.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where" }),
      k.person("user", { label: "Whose role", from: "node", none: "Nobody else has a role there." }),
    ],
    recap: (v, w) => w.user + " will lose their role in " + w.node + ". Stroma refuses if it would leave the organisation without an owner.",
    verb: "Take back the role",
  });
}
