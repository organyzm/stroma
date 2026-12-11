# The Stroma site

Static pages that present Stroma feature by feature, with real screenshots of Element Web. Published by
`.github/workflows/pages.yml` at <https://organyzm.github.io/stroma/>. Design plan: [design.md](design.md).

| Path | What |
|---|---|
| `build.mjs` | the content of every page and the template; writes `*.html` (`node site/build.mjs`, no dependency) |
| `style.css`, `fonts/` | one stylesheet; Schibsted Grotesk and Spline Sans Mono (SIL OFL 1.1, licences next to them) |
| `img/*.webp`, `img/thumb/` | the screenshots, full size and thumbnails |
| `img/captures.json` | for each screenshot: the account it was taken as, the screen, the client, the time |
| `captures/` | the script that takes them |

## Taking the screenshots again

`site/captures/run.sh` (operations machine with SSH access to the bench, `node`, `npm` and `chromium`):

1. holds the bench lock (`/tmp/stroma-bench.lock`, as `bench/run.sh`);
2. resets the Stroma test bench (`bench/run.sh --reset --no-series`);
3. creates the demo accounts in the bench's MAS (`accounts.sh`: `lea`, `tom`, `dupont`, `claude`; passwords
   generated into `~/.config/stroma-site/bench.json`, never committed);
4. builds Acme Studio, the README's Quickstart, with `@matrix-stroma/sdk` (`scenario.mjs`), then drives Element Web
   as Lea, Tom and Ms Dupont, one headless Chromium profile each, so each person keeps one device
   (`element.mjs`, `capture.mjs`): command centers, verification of Stroma by emojis, requests, approvals by reply,
   a move, a delegation; Claude, Tom's agent, talks to the MCP server (`agent.mjs`, a script, no language model);
5. encodes the screenshots as WebP (`optimize.mjs`, by the same Chromium) and rebuilds the pages;
6. resets the bench again, so that the demo accounts and their rooms are gone (`--no-final-reset` keeps them for a
   look by hand).

`capture.mjs --from <step> --until <step>` runs part of it on a bench already set up (steps: login, setup,
commandRooms, verify, visibility, nesting, permissions, approval, mailpit, moves, agents, anyclient).

Every picture is a real screen: Element Web, or a page the bench serves (Stroma's verification page, Mailpit), and
`captures.json` says which. Nothing is drawn or retouched; pictures are only scaled.

Where the bench's model differs from the README: it has no `client` kind (Dupont Bakery is a `project`), and a
`folder` gets no room, so Element hangs Dupont Bakery under Acme Studio.
