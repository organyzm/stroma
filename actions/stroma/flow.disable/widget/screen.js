// SPDX-License-Identifier: Apache-2.0
// Its screen: stop a flow.
export default async function (k) {
  const flows = (await k.session.call("flow.list", {}).catch(() => ({ output: {} }))).output?.flows ?? [];
  return k.screen({
    fields: [k.choice("name", { label: "Flow", options: flows.filter((f) => f.on).map((f) => ({ value: f.name, label: f.name, help: f.summary })), empty: "No flow runs." })],
    recap: (v, w) => "Stroma will stop running " + w.name + " until it is started again.",
    verb: "Stop",
  });
}
