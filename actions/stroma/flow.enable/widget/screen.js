// SPDX-License-Identifier: Apache-2.0
// Its screen: start a flow.
export default async function (k) {
  const flows = (await k.session.call("flow.list", {}).catch(() => ({ output: {} }))).output?.flows ?? [];
  return k.screen({
    fields: [k.choice("name", { label: "Flow", options: flows.filter((f) => !f.on).map((f) => ({ value: f.name, label: f.name, help: f.summary })), empty: "Every flow already runs." })],
    recap: (v, w) => "Stroma will run " + w.name + " again on its times and events.",
    verb: "Start",
  });
}
