// SPDX-License-Identifier: Apache-2.0
// Its screen: invite someone by e-mail into a space, with a role.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Into" }),
      k.email("email", { label: "Their e-mail address", placeholder: "name@example.com" }),
      k.choice("role", { label: "Role", options: k.roles }),
    ],
    recap: (v, w) => w.email + " will receive a link. Once they sign in with it, they will be " + w.role.toLowerCase() + " in " + w.node + ".",
    verb: "Send the invitation",
  });
}
