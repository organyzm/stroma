// SPDX-License-Identifier: Apache-2.0
// Its screen: vouch for someone's identity from your own verified device.
export default function (k) {
  return k.screen({
    intro: "Compare the key with the one their Element shows (Settings, Security). Stroma will ask you to confirm from your own device.",
    fields: [
      k.space("node", { label: "Organisation" }),
      k.person("user", { label: "Who", from: "node", root: true }),
      k.text("master_key", { label: "Their key", placeholder: "Base64 key their client shows" }),
    ],
    recap: (v, w) => "Stroma will trust " + w.user + "'s devices as if they had verified it themselves, because you vouch for them.",
    verb: "Vouch",
  });
}
