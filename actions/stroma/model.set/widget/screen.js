// SPDX-License-Identifier: Apache-2.0
// Its screen: change the model (the kinds, roles and rules of the organisation).
export default function (k) {
  return k.screen({
    intro: "Preview it first (Preview a model). The model says which kinds go where, what each role allows, what waits for an approval.",
    fields: [k.text("model", { label: "The new model", multiline: true, rows: 10, help: "Its YAML text, or the name of a shipped one (stroma/default)." })],
    input: (i, v) => ({ model: v.model ?? "" }),
    recap: () => "The organisation will follow this model from now on; Stroma refuses it if spaces or roles would no longer fit.",
    verb: "Change the model",
  });
}
