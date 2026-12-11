# Widgets (stroma-08)

A widget is a screen inside a Matrix client (Element Web and Desktop): the "Tree" widget of Stroma, and the screens of
capabilities. **A widget never does more than the person using it**: it signs in with that person's OpenID token and
calls Stroma's API like any client; Stroma checks every call again (the model, the Gate, approvals, the person's own
device when the model asks for it). The widget only chooses what to show.

## A capability's widget

A capability declares its screen in its manifest:

```toml
[widget]
url = "widget/index.html"     # absolute (https://…), or relative to the service's public_url
name = "E-mail"               # its title in the client (default: the manifest's summary)
```

and the operator says where browsers reach the service's public files:

```toml
[[capabilities.services]]
manifest = "/etc/stroma/capabilities/send-email/capability.toml"
url = "http://send-email:8090"                  # where Stroma calls it (private)
public_url = "https://mail.acme.example"        # where browsers load its widget (public)
```

The widget is served by the capability, **on its own origin**, never on Stroma's: a capability's code cannot reach the
Tree widget's session or any other widget's. Only the widget's files need to be public; its actions stay private.

### Where it shows

In each person's **command center** (stroma-16), as state written by Stroma's device, its creator
(`im.vector.modular.widgets`, state key `stroma-cap-<capability>`): every capability with a widget, without a space;
the widget lets the person pick among the spaces they see where it is enabled, or, when that space is hidden from
them, the highest spaces they see below it (`GET /capabilities/{name}/where`). The
Tree, **Actions** (below) and the first capability widget are pinned at the top (`io.element.widgets.layout`, three at most).

The rooms of spaces keep the **Tree** only: since stroma-16 no capability widget is pinned there any more (the
projection removes those it had put, with an empty content). Organyzm's app shows no widget, so nothing changes for it.
A command center of before stroma-16 gets its widgets the first time Stroma's device writes there after the update.

### Its URL

Stroma adds what the widget needs: `stroma_api` (the API as browsers reach it: `[api] public_url` + `/_stroma/v0`, the
first version's prefix, an alias of `/_stroma/v1` kept for the URLs already in rooms),
`capability`, `node` (the space's key; absent in a command center) and the variables the client fills:
`room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id`. A widget should talk only to the Stroma it was
configured for (the example's server fills it from `STROMA_API_URL` and its CSP names it).

### Calling the API from another origin

The API answers cross-origin calls (CORS) from the widgets' origins, taken from the loaded manifests, and from
`[api] cors_origins`; any other origin gets no CORS header. Sessions are bearer tokens in the widget's memory, never
cookies. The widget SDK is served to any origin at `/_stroma/v0/widgets/sdk/index.js` (public code).

## @matrix-stroma/widget-sdk

`widgets/sdk` (Apache-2.0, one ES module, no dependency; [README](../widgets/sdk/README.md)):

- `connect({ api })`: agrees capabilities with the client (none asked), asks it for the person's OpenID token
  (`getOpenIDCredentials`), signs in at `POST /login/openid` with `user_id` = the `$matrix_user_id` the client gave.
  Stroma asks the person's own homeserver who the token belongs to, and refuses a token of another account
  (`401 openid_mismatch`) or one its server does not know.
- `access(session, { node, action })`: `write` (the person holds what the action requires there), `read` (they see the
  space: read-only, with **Request access**), `none` (they do not see it: show nothing of it). From `GET /nodes/{ref}`
  and `GET /can`; Stroma still checks each call.
- `session.call(action, input)`: `done`, `held` (an approval, or the person's confirmation from their device) or a
  `StromaError` with the stable code (`refused`, `denied`…).
- `session.requestAccess(node, permission)`: the action `access.request` (below).

The Tree widget is written on it (`widgets/tree/app.js` imports `../sdk/index.js`).

## The Actions widget: the generic form (stroma-16)

`widgets/action/`, served by the daemon at `/_stroma/v0/widgets/action/` (the API's origin, like the Tree), pinned in
each command center: every action the person may launch (main, then expert; never the internal ones), and for each
one a form **built from its input schema** (`form.js`): a choice is a list, a space is picked among those the person
sees (the fields the action names as targets), a boolean a box, an object JSON, a **secret** a password field (sent to
the API only, never in a message), a **package** a file (`POST /action-packages`, then its upload ID). Running it is
`POST /actions/{name}`: done, held ("you will be told in Impulse") or the refusal with its reason; the command that does
the same in the command center is shown under the form. `?action=<id>` opens one action. An action with its own widget
(a received action, `widget` in its folder) shows that one instead, in the command center.

The same form exists as a thread of the command center for clients without widgets (Element X): see
[requests](requests.md).

## Confirmation from the person's device

The model's `device:` actions run only from a checked device (rule R3, stroma-requests). Asked from a widget or the API
(a session the homeserver alone vouches for), such an action is **held until the person confirms it from their own
verified device**: Stroma asks them in their Impulse room ("Confirm from this device…"), they reply
`approve`, and only then does it run (`Pipeline::decide` checks the device, as for any approval). One hour to
confirm. Never for an agent, never for `approval.decide` and `member.vouch` (their proof is the device itself), and
not when the call would also wait for someone's approval: then it is refused, to be sent from the device directly.

## Secrets

A widget form that sets an account (the e-mail widget's "Mailbox" for owners) calls `account.set` (or
`action.enable`) through the API: write-only, journaled as `[secret]`, never answered back, never in a Matrix
message.

## Request access

`access.request { node, permission?, reason? }` (needs `view`): Stroma tells the people who hold `grant` on that space,
in their Impulse rooms, who asks for what; it grants nothing by itself. Journaled with who was asked.

## The e-mail widget (send-email)

`examples/capabilities/send-email/widget/`, served by its `server.py` at `/widget/`: the form (to, subject, message,
the instance when several hold), active for who may send, read-only with **Request access** for who only sees the space,
nothing for the others; for owners, the space's mailbox (write-only). A send by a member waits for an owner (the
manifest's `approval = { by = "manage" }`).

## Limits

- **Element X** (mobile) shows few widgets yet: use Element Web or Desktop (ECARTS).
- Widgets are tested in a real browser on the bench (WIDGETS series) inside a minimal client page that embeds them as
  Element does; Element's own screens are checked by hand.

## Widgets of received actions

An action added as a package (`action.create`, [actions.md](actions.md)) may carry its own screen (`widget/`, static
files). It is served from **another origin** than the API, set by the operator: `[widgets] origin =
"https://widgets.acme.example"`, a host pointed at the daemon; `GET /_stroma/v1/action-widgets/<id>/<path>` answers only
for that host, so a received widget never runs where the API's sessions live. Without `[widgets] origin`, received
widgets are not served. Each person's command center shows them (state key `stroma-action-<id>`, with `action` and
`stroma_api` in the URL), next to the Tree and the generic Actions widget.
