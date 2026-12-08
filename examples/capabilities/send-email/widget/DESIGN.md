# E-mail widget — design plan

Third-party context, like the Tree widget (`widgets/tree/DESIGN.md`): it lives inside Element, next to the Tree, so it
uses the same quiet palette close to Element's light theme rather than any brand.

- **Colours**: ink `#17191c`, muted `#737d8c`, line `#e3e8f0`, surface `#ffffff`, accent `#0dbd8b` (the one primary
  action: Send), note `#fff8e6` (the read-only banner), danger `#d1394f` (errors in the status line).
- **Type**: Inter, then the system UI font, 14 px; labels muted 13 px; the space's name 500 in the bar.
- **Layout**:

```
┌ E-mail  Dupont ─────────────────── @bob:server ┐
│ (read-only: You can see this space but…  [Request access]) │
│ To       [client@example.com              ]   │
│ Subject  [                                ]   │
│ Message  [                                ]   │
│ From studio@…                        [Send]   │
├ Mailbox of this space (owners only) ──────────┤
│ SMTP URL [••••••••]   Write-only…      [Set]  │
└──────────────────────────────── status line ──┘
```

- **Principles**: one action per screen; the three states (write, read-only, nothing) are told in words, with the reason
  Stroma gives; a held send says who it waits for; secrets are typed in a password field and never shown back; under
  420 px the labels go above their fields.
