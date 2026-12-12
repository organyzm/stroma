// SPDX-License-Identifier: Apache-2.0
// Its screen: cancel an invitation.
export default function (k) {
  return k.screen({
    fields: [
      k.space("node", { label: "Space of the invitation" }),
      k.text("invitation", { label: "Invitation", help: "Its reference, in the answer you got when you invited them." }),
    ],
    recap: () => "The link of this invitation will stop working.",
    verb: "Cancel the invitation",
  });
}
