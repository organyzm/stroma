// SPDX-License-Identifier: Apache-2.0
// Its screen: take your own account of a capability away (Stroma forgets it).
export default function (k) {
  return k.screen({
    fields: [k.text("capability", { label: "Capability", placeholder: "github" })],
    recap: (v, w) => "Stroma forgets your own " + w.capability + " account; your calls use the space's again when there is one.",
    verb: "Disconnect",
  });
}
