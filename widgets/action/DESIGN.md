# Actions widget: design plan (stroma-18)

One app inside Element (Web and Desktop), pinned in each person's command center: every action they may launch,
each with its own screen. Audience: the people of an organisation (a founder, a project lead, a client), not
developers. Primary job: do one thing in the organisation (move a space, give a role, invite someone, approve a
request) and know, before confirming, exactly what will happen.

## Identity

Stroma's own, the site's (`site/design.md`): the stained slide. The widget is a working tool inside another app,
so it is quieter than the site: one accent, small type, no hero.

| Name | Hex | Role |
|---|---|---|
| Glass | `#fbf9fb` | background |
| Hematoxylin | `#2b2350` | text, outlines, the tree's rules |
| Eosin | `#c94470` | the one accent: the chosen space or person, the button that runs |
| Eosin wash | `#f4dde5` | the recap plate: what will happen, in words |
| Fixative | `#655f7e` | secondary text, kinds, the command |

Type: Schibsted Grotesk 400/600 (served by the daemon, SIL OFL), 14 px, sentence case; Spline Sans Mono only for
`!commands` and Matrix IDs.

## Layout

```
┌ ▣ Actions ──────────────────────────────── @tom:acme.example ┐
│ [Find an action] ☐ Expert │ Move a space                      │
│ Everyday                  │ Move a space and everything below │
│  Create a space   !create │ Space to move                     │
│  Move a space     !move ◀ │ ┃ Acme Studio        organisation │
│  Give a role      !grant  │ ┃┃ Clients           folder       │
│  …                        │ ┃┃┃ Dupont Bakery ◀  project      │
│ Expert                    │ New place  (same tree)            │
│  …                        │ ┌──────────────────────────────┐  │
│                           │ │ Dupont Bakery will move under │  │ ← the recap plate (eosin wash)
│                           │ │ Beta. Its rooms keep their IDs│  │
│                           │ │ [ Move ]   !move dupont~… … │  │
│                           │ └──────────────────────────────┘  │
└───────────────────────────┴───────────────────────────────────┘
```

Narrow screens (Element's side panel, a phone): the list fills the widget; picking an action shows its screen with
**All actions** to go back.

## Principles

1. **The recap plate is the memorable thing**: like the label of a slide, it says in one sentence what will happen
   (`Tom will be member in Website redesign.`), and it changes as you choose. The button is named by the verb.
2. **Pick, don't type**: a space is chosen in the tree (depth shown by thin rules, like nested tissue), a person among
   the people of the space (`space.people`), a role or a visibility as buttons. Typing is left for names and
   e-mail addresses; a Matrix ID can still be typed for someone not there yet.
3. **Nothing is decided here**: the screen runs `POST /actions/{name}`; a refusal shows Stroma's reason, a held call
   says who will decide and that the answer comes in Impulse.
4. The command that does the same in the command center is shown small under the button: the widget teaches the
   commands without asking anyone to learn them.
5. Quality floor: keyboard focus visible, radio groups with roles, reduced motion (no animation at all), contrast
   ≥ 4.5:1 for text.

## Review against the brief

- First idea: keep the Element-green look of the Tree widget. Rejected: the brief asks for Stroma's own identity
  (stroma-14), so the slide palette, with fewer devices than the site.
- First idea for screens: a card per field. Rejected (the SaaS card kit): fields are plain rows on glass; only the
  recap is a plate.
- All-caps group labels replaced by sentence-case headings (Everyday, Expert).
