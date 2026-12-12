// SPDX-License-Identifier: Apache-2.0
// Its screen: stop being an agent.
export default function (k) {
  return k.screen({
    fields: [],
    recap: () => "This account will no longer be an agent. The delegations given to it stop.",
    verb: "Stop being an agent",
  });
}
