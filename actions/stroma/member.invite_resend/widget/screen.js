// SPDX-License-Identifier: Apache-2.0
// Its screen: send an invitation's link again.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space of the invitation" }),
      k.text("invitation", { label: "Invitation", help: "Its reference, in the answer you got when you invited them." }),
      k.email("email", { label: "Their e-mail address" }),
    ],
    recap: (v, w) => "A new link will be sent to " + w.email + "; the previous one stops working.",
    verb: "Send again",
  });
}
