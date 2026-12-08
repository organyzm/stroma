# @matrix-stroma/widget-sdk

What a widget of Stroma needs inside a Matrix client (Element Web, Element Desktop): the person's identity, checked by
Stroma; what they may do on a space; calls through Stroma's API. License: Apache-2.0. No dependency, no build: one ES
module, also served by Stroma at `<api>/widgets/sdk/index.js` (to any origin) so that a capability's widget, on its own
origin, can import it. From npm, for a bundled widget: `npm install @matrix-stroma/widget-sdk`.

```js
import { access, connect, widgetParams } from "https://stroma.acme.example/_stroma/v0/widgets/sdk/index.js";

const params = widgetParams(location.search);          // node, capability, stroma_api, user, widgetId, parentUrl
const session = await connect({ api: "https://stroma.acme.example/_stroma/v0", params });
const right = await access(session, { node: params.node, action: "mail.send" });
if (right.state === "write") {
  const out = await session.call("mail.send", { node: params.node, to, subject });
  // out.status: "done" | "held" (waiting for an approval, or for the person's confirmation from their device)
} else if (right.state === "read") {
  // read-only: show what is there, and a "Request access" button
  await session.requestAccess(params.node, right.permission);
} // "none": the person does not see this space: show nothing of it
```

## How the identity is checked

1. `connect()` agrees capabilities with the client (none asked), then asks it for an OpenID token of the person
   (`get_openid`, MSC1960). Element asks the person once ("Remember this").
2. The token goes to `POST <api>/login/openid` with `user_id` = the `$matrix_user_id` the client gave the widget.
   Stroma asks **the person's own homeserver** who the token belongs to
   (`/_matrix/federation/v1/openid/userinfo`), accepts only a user of that server, and refuses a token of another
   account (`openid_mismatch`).
3. The session token (`Authorization: Bearer`) lives in the widget's memory only.

The widget never decides anything: Stroma checks every call again (the authorization model, the Gate, approvals, and
the person's own device when the model lists the action under `device:`; such a call answers `held` and the person
confirms it in their encrypted command room with Stroma).

## API

- `connect({ api, params?, readyMs? })` → `Session`; `signIn({ api, openid, user })` without a client.
- `access(session, { node, permission?, action? })` → `{ state: "write" | "read" | "none", permission, reason }`.
- `Session`: `call(action, input)`, `preview(action, input)`, `node(ref)`, `can(permission, node, user?)`,
  `actions()`, `requires(action)`, `capabilitiesAt(node)`, `where(capability)`,
  `requestAccess(node, permission?, reason?)` (the action `access.request`: the people who give roles there are told).
- `WidgetApi`: the widget side of MSC2762 (`getOpenIDCredentials()`, `navigate(uri)`).
- `widgetParams(search)`, `StromaError` (`code`, `status`).

## Secrets

An account of a capability (an SMTP URL, an API key) is set with `session.call("account.set", …)` or
`capability.enable`: through the API, never in a Matrix message (it would stay in the room's history; Stroma refuses
it there). It is write-only: Stroma never answers it back.

`npm test` runs the Node test runner (`node --test`).
