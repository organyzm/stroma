# Design plan: the Stroma site

## Since stroma-18: the story of Acme Studio, for the people who run an organisation

Julien's brief (2026-12-11): the site's reader is now **a person who runs an organisation**, not a developer; plain
sentences, no jargon (no OpenFGA, rule R3, application service in the story). The site keeps its identity (below) and
changes its structure:

- **Home**: the pitch (`Turn a Matrix space into an organisation. Actions are the key.`), the six ideas in a quiet
  three-column list with hairline rules (command center, Impulse, who may do what, your own actions, agents, approval
  and trace), then the chapters.
- **Ten chapters**, numbered because they are a sequence (a year at Acme Studio: Karim installs, Lea builds, rights,
  an action of Acme's own, approval, trust, Claude, reorganising, flows, any client). Each keeps the slide layout:
  real screenshots of Element Web, a label under each, what Element does not show said in a note.
- Code moves out of the pages (it is in [docs/developers.md](../docs/developers.md)); only Karim's one command stays.
- The pages of the former feature list redirect to the chapter that tells them now.

The rest of this plan (palette, type, the slide) is unchanged.


The site presents Stroma to developers who run or build on a Matrix homeserver. Its primary job: show, feature by
feature, **what people actually see in Element Web** once Stroma is added to their server, with real screenshots
taken automatically on the Stroma test bench (`site/captures/`). Secondary job: the code or command behind each
screen, and the way to the README and the docs.

Audience: backend and Matrix developers, self-hosters, people choosing a base for an organisation tool. They read
code, distrust marketing, and want to see the real thing.

## Subject and its vernacular

"Stroma" is the supporting tissue of an organ: the framework that holds the working cells in place. Under a
microscope, on a stained slide (hematoxylin and eosin), it is the pink mesh around violet nuclei. The product is the
same idea for Matrix: the structure (nested spaces, roles that flow down, actions) around the rooms where people work.
The visual language comes from that world: **slides, stains, labels on glass**, and nested outlines like tissue
compartments. No Reskif identity: Stroma is a third-party open-source project with its own face.

## Colour (5 named values)

| Name | Hex | Role |
|---|---|---|
| Glass | `#fbf9fb` | page background: a cool, faintly pink white (a cleared slide), never cream |
| Hematoxylin | `#2b2350` | text, outlines, code background: the violet-black of stained nuclei |
| Eosin | `#c94470` | the single accent: link underlines, the current page, the hero's innermost compartment |
| Eosin wash | `#f4dde5` | the slide label under each screenshot, quiet panels |
| Fixative | `#655f7e` | secondary text, details of captions |

Contrast: Hematoxylin on Glass ≈ 14:1; Fixative on Glass ≈ 6:1; Eosin on Glass ≈ 4.6:1 (large text, underlines,
outlines). Links are Hematoxylin text with an Eosin underline.

## Type

- **Schibsted Grotesk** (self-hosted, latin subset, 400/600/800): prose and headings. A newspaper-born grotesque with
  sturdy capitals: headings set large and tight (−0.02em), sentence case.
- **Spline Sans Mono** (self-hosted, 400): code and commands only, never as a label face.
- Scale (major third, 1.25): 14 / 17.5 (body, 1.6 line-height) / 22 / 27 / 34 / 54 (home headline, clamped down to 36
  on mobile). Measure: 64ch for prose.

## Layout

Home:

```
┌──────────────────────────────────────────────────────────────┐
│ Stroma                              Features  GitHub         │
├──────────────────────────────────────────────────────────────┤
│ Turn a Matrix server       ┌ Acme Studio ───────────────┐    │
│ into an organisation.      │ ┌ Clients ───────────────┐ │    │
│                            │ │ ┌ Dupont Bakery ─────┐ │ │    │
│ short paragraph            │ │ │ ┌ Website redesign┐│ │ │    │
│ [Read the README] [GitHub] │ │ │ │ ┌ Homepage ─────┐││ │ │    │
│                            │ │ │ │ │ ■ Write copy  │││ │ │    │
│                            └─┴─┴─┴─┴───────────────┴┴┴─┴─┘    │
├──────────────────────────────────────────────────────────────┤
│ "Every screenshot here is Element Web on the Stroma bench"   │
│ feature list: name + one line + thumbnail of its capture     │
│ (two columns desktop, one mobile; not numbered: no sequence) │
├──────────────────────────────────────────────────────────────┤
│ How the screenshots are taken · footer                       │
└──────────────────────────────────────────────────────────────┘
```

The hero's nested outlines are the one memorable element: the Quickstart tree of the README drawn as tissue
compartments, each a thin Hematoxylin outline, the innermost (the task) filled with Eosin. Everything else is quiet.

Feature page:

```
┌──────────────────────────────────────────────────────────────┐
│ Stroma / Feature name                                        │
│ H1 feature name                                              │
│ two or three sentences (left column, 64ch)                   │
│ ┌──────────────────────────────────────────────┐             │
│ │ screenshot (Element Web, real)               │             │
│ ├──────────────────────────────────────────────┤             │
│ │ slide label: who, which screen, what shows   │ eosin wash  │
│ └──────────────────────────────────────────────┘             │
│ code / command behind it (Hematoxylin block)                 │
│ what Element Web does not show (when relevant)               │
│ previous feature                           next feature      │
└──────────────────────────────────────────────────────────────┘
```

Left-aligned throughout. Screenshots at full content width (max 1100 px), with a 1 px Hematoxylin border and the
label plate directly under it, like the frosted end of a slide. On mobile everything stacks; a screenshot opens full
size when tapped.

## Principles

1. **The screenshot is the evidence.** Each one says whose account it is, which screen, and that it is Element Web
   on the bench. No mock-up, no retouching; crops only. When Element Web does not show something (an agent's MCP
   session, Element X), the page says so and shows what does appear.
2. **Code next to the screen.** The command or SDK call that produced what you see, as in the README.
3. **One accent.** Eosin only for the current place, link underlines and the hero's core. No gradients, no shadows,
   no rounded-card grid.
4. Plain words, sentence case, active voice. No all-caps labels, no numbered markers (the features are not a
   sequence), no arrow glued to links.
5. Light: static HTML, one CSS file, two self-hosted fonts, no JavaScript framework; screenshots as WebP.

## Review against the brief (first pass, then changes)

- First instinct: a dark "developer tool" page with one bright accent. That is the near-black plus acid accent
  default. Changed to a light slide-glass palette taken from the H&E stain, specific to the word "stroma".
- First feature grid: identical rounded cards with shadows (the SaaS kit). Changed to a two-column list with hairline
  separators and real thumbnails, no shadow, a 2 px radius on screenshots only.
- Numbered features (01 to 08) removed: the README's list is not a process.
- A monospace face for captions was considered; captions use the grotesque at small size, mono is for code only.
