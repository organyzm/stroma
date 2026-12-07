# Tree widget — design plan

Third-party context: the widget lives inside Element (or another Matrix client), so its own design comes first
and stays close to Element's light theme rather than to any brand.

- **Colours**: ink `#17191c`, muted `#737d8c`, line `#e3e8f0`, surface `#ffffff`, hover `#f4f6fa`,
  accent `#0dbd8b` (Element green, for the one primary action and drop targets), danger `#d1394f` (archive).
- **Type**: Inter, then the system UI font, 14 px; names 500, the title 600; kinds as small outlined pills.
- **Layout**:

```
┌ Tree ─────────── @alice:server ── [New space] ┐
│ Acme                (Organisation)   + Go Kind Archive │
│   Clients           (Folder)         + Kind Archive    │
│     Dupont          (Project)        + Go …            │  ← drag a row onto another
│ ┌ Move Dupont under Beta? ───────────────────────────┐ │
│ │ • Dupont moves from Clients to Beta; rooms keep IDs │ │  ← preview, then Apply / Cancel
│ └─────────────────────────────────────────────────────┘ │
└──────────────────────────────────────── status line ───┘
```

- **Principles**: one tree, depth by indentation only; actions appear on hover, focus or selection (always on
  narrow screens); every change shows its preview or its result in the status line; refusals are shown with the
  reason given by Stroma; nothing is decided in the widget (the server checks everything again).
