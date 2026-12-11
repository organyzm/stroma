# @matrix-stroma/sdk

Build on [Stroma](../README.md) from TypeScript: sign in, call the stable API `/_stroma/v1` and every action with
types, and write capabilities. Apache-2.0. Node 22.18 or later (it runs the TypeScript sources as they are), or any
bundler.

```bash
npm install @matrix-stroma/sdk
```

It depends on [`@matrix-stroma/widget-sdk`](../widgets/sdk) of the same version. A step-by-step capability:
[tutorial 4](../docs/tutorials/04-capability-typescript.md).

```ts
import { signInWithPassword } from "@matrix-stroma/sdk";

const s = await signInWithPassword({
  api: "https://stroma.acme.example",           // /_stroma/v1 is added
  homeserver: "https://matrix.acme.example",    // a local account: the homeserver's login, served by MAS
  user: "lea", password: process.env.PASSWORD!,
});
const acme = await s.spaces.create({ name: "Acme Studio", kind: "organization" });
const web = await s.spaces.create({ name: "Website", kind: "project", parent: acme.id });
await s.roles.grant(web, "@tom:acme.example", "member");
console.log((await s.can("contribute", web, "@tom:acme.example")).reason);
const r = await s.call("space.rename", { node: web.id, name: "Website redesign" });   // typed input
for await (const n of s.spaces.tree({ root: acme })) console.log("  ".repeat(n.depth) + n.name);
await s.close();
```

## Signing in

| | |
|---|---|
| `signInWithPassword({api, homeserver, user, password})` | a local account (MAS's compatibility login); `close()` logs that Matrix session out |
| `signInWithDeviceCode({api, homeserver, prompt})` | MAS's OAuth 2.0 device grant: shows a code, the person approves in their browser |
| `signInWithMatrix({api, homeserver, accessToken})` | a Matrix token of **any** homeserver: its OpenID token, checked by Stroma against that server |
| `signInWithOpenId({api, openid, user})` | an OpenID token you already have (the widget SDK's `signIn`) |

The Stroma session is signed in again by itself when it is gone (Stroma restarted), from the Matrix token.

## The client

`Stroma` extends the widget SDK's `Session` (same HTTP client, same `StromaError` codes: `refused`, `denied`,
`invalid_input`, `not_found`, `out_of_scope`…):

- `call(action, input)`: **any action of the catalog**, Stroma's own (input typed from `actions/stroma/`) or a capability's;
  `{status: "done", output, node}` or `{status: "held", call_id, reason}`; `wait(call_id)` until it ran.
- `preview(action, input)`, `can(permission, node, user?)`, `node(ref)`, `actions()`, `action(name)`, `version()`.
- `spaces`: `create`, `get`, `tree` (async iterator over pages), `search`, `move` (`dryRun`), `rename`, `setKind`,
  `setVisibility`, `archive`, `restore`. `roles`: `grant`, `revoke`.
- `capabilities`: `list`, `at`, `where`, `enable` (with its write-only `account`), `disable`, `setAccount`.
  `accounts`: `list`, `connect` (OAuth), `set`.
- `approvals`: `list` (what you may decide), `get`, `approve`/`reject` (from your device, below). `calls`: `list`, `get`,
  `wait`.
- `delegations`: `list({all})` (`{given, received}`), `grant(agent, node, actions, {until | duration, note})` (from your
  device when one is given, else held until you confirm there), `revoke(id | agent)` ([agents and MCP](../docs/mcp.md)).
- `op(operationId, params, body)`: any operation of the OpenAPI description, typed.

Types come from [`docs/openapi-v1.json`](../docs/openapi-v1.json) and `actions/stroma/*/` (`npm run generate` writes
`src/generated.ts`; the test fails when it is behind). For a running Stroma's capabilities:
`stroma-sdk types --api <url> --homeserver <url> --out stroma-actions.d.ts` (with `STROMA_MATRIX_TOKEN`) writes a module
that adds their inputs to `ActionInputs`.

## From the person's device

What the model keeps for devices (approvals, its `device:` actions) is sent from the person's own Matrix client, end
to end encrypted in their command center with Stroma (rule R3): the API alone cannot. The SDK holds no Matrix keys; give it
your client:

```ts
import { commandRoom, fromMatrixJs } from "@matrix-stroma/sdk";
const { event_ns } = await s.version();
s.withDevice(commandRoom({ client: fromMatrixJs(matrixClient), room: commandRoomId, ns: event_ns,
                           stroma: "@stroma_device:acme.example" }));
await s.approvals.approve(callId);   // a structured request in the command center; Stroma's answer
await s.delegations.grant("@stroma_agent_claude:acme.example", web, ["space.create"], { duration: "8h" });
```

## Capabilities

```ts
import { capability, fail, serve } from "@matrix-stroma/sdk";

export const tickets = capability({
  name: "tickets",
  calls: ["space.create"],                          // ctx.api may call these, as the person
  actions: {
    open: {
      requires: "contribute",
      input: { title: "string", body: "string?" },  // input.title: string, typed
      async run({ input, node, api }) {
        if (!api) fail("no API token");              // 4xx: failed, not retried
        const r = await api.call("space.create", { name: input.title, kind: "task", parent: node.id });
        return { ticket: r.status === "done" ? r.node : null };
      },
    },
  },
});

await serve(tickets);   // PORT, STROMA_SIGNING_SECRET(_FILE), STATE_DIR, STROMA_API_URL (for a widget)
```

- `stroma-sdk manifest tickets.ts --out .` writes `capability.toml`, the file Stroma's configuration names
  (`manifest(cap)` in code). Stroma loads manifests from files, never from the service.
- `serve()` refuses a call whose `Stroma-Signature` is missing, wrong or older than 5 minutes (401); runs each call ID
  once (a retry or a replay gets the first answer; `STATE_DIR` keeps them across restarts); answers 2xx `{output}`, 4xx
  for `fail()` (not retried), 5xx otherwise (Stroma retries with the same call ID); relays `POST /events` (the changes
  in `subscribe`, signed) to `onEvent`; serves `widget.dir` at the widget's URL with a CSP naming only Stroma, and
  `/healthz`. `handler()` gives the same for your own HTTP server.
- `sign()` and `verify()`: the signature, for tests or another framework.

Example: [`examples/capabilities/tickets`](../examples/capabilities/tickets).

## Development

`npm test` checks the generated types, type-checks and runs the tests (`node --test`). `npm run build` writes `dist/`
(JavaScript and declarations) for publication. In the repository, the `stroma-source` condition makes Node load the
TypeScript sources directly: `node --conditions=stroma-source app.ts`.
