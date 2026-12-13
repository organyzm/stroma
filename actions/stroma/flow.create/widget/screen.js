// SPDX-License-Identifier: Apache-2.0
// Its screen: add a flow (its YAML text: a trigger and the actions it runs).
export default function (k) {
  return k.screen({
    intro: "A flow runs actions by itself, on a time or an event, with the rights of whoever it acts for. Each action is checked as usual.",
    fields: [k.text("flow", { label: "The flow", multiline: true, rows: 10, help: "Its YAML text (see the docs: flows)." })],
    input: (i, v) => ({ flow: v.flow ?? "" }),
    recap: () => "The flow will be checked and added, stopped until you start it.",
    verb: "Add the flow",
  });
}
