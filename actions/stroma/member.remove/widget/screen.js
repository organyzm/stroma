// SPDX-License-Identifier: Apache-2.0
// Its screen: where, and who leaves it (with everything below it).
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where" }),
      k.person("user", { label: "Who leaves", from: "node", none: "Nobody else has a role there." }),
    ],
    recap: (v, w) => w.user + " will lose every role in " + w.node + " and below it, private spaces included. Stroma refuses if it would leave the organisation without an owner.",
    verb: "Remove",
  });
}
