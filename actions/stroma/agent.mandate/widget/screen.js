// SPDX-License-Identifier: Apache-2.0
// Its screen: switch the account mandate of your own account.
export default function (k) {
  return k.screen({
    intro: "Called from a private place of your own account, its agent acts with all your rights, never more.",
    fields: [
      k.space("node", { label: "Your account" }),
      k.choice("on", { label: "Mandate", options: [{ value: true, label: "On" }, { value: false, label: "Off" }], initial: true }),
    ],
    recap: (v, w) => "Account mandate " + w.on.toLowerCase() + " for " + w.node + ".",
    verb: "Switch",
  });
}
