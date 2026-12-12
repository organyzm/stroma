# Actions widget

The widget of each person's command center (stroma-16, stroma-18): **one app, a screen per action**. Served by
stroma-daemon at `/_stroma/v0/widgets/action/`, signed in with the person's OpenID token through the widget SDK
(`../sdk`). `?action=<id>` opens one action. Design plan: [DESIGN.md](DESIGN.md).

| File | What |
|---|---|
| `index.html`, `style.css` | the shell: the list of actions (everyday, then expert), the pane of the chosen one |
| `app.js` | signs in, loads the catalog and the tree, opens a screen, runs it (`POST /actions/{name}`), shows Stroma's sentence |
| `kit.js` | the pieces of the screens: a space picked in the tree, a person among the people of a space (`space.people`), choices as buttons, text, a zip; the recap plate; pure helpers tested by node |
| `form.js` | the generic form of an action without a screen of its own, from its input schema |
| `../../actions/stroma/<id>/widget/screen.js` | the screen of each action of the socle, served at `screens/<id>.js` |

A screen is an ES module whose default export receives the kit and returns `k.screen({ fields, recap, verb })` (an
action that runs), `k.read({ fields, render })` (a read, shown at once) or `k.custom({ mount })`:

```js
export default function (k) {
  return k.screen({
    fields: [k.space("node", { label: "Space to archive" })],
    recap: (v, w) => w.node + " and everything below it will be archived.",
    verb: "Archive",
  });
}
```

Tests: `cd widgets/action && npm test` (the kit, and every screen of the socle built against a fake kit: its fields
are input fields, every required field is asked, its recap is words, never an identifier).
