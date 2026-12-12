// SPDX-License-Identifier: Apache-2.0
// Its screen: where, who (among the people of the organisation, or typed), which role.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Where", help: "The role holds there and in everything below it." }),
      k.person("user", { label: "Who", from: "node", root: true, none: "Nobody else is in this organisation yet: type their Matrix ID below." }),
      k.choice("role", { label: "Role", options: k.roles, help: "Another role of your model: !grant in your command center." }),
    ],
    recap: (v, w) => w.user + " will be " + w.role.toLowerCase() + " in " + w.node + " and everything below it, and invited to its rooms.",
    verb: "Give the role",
  });
}
