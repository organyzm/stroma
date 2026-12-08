# tickets: a capability written with @matrix-stroma/sdk

`tickets.open` opens a ticket: a task space under the space it is asked in, created **through Stroma's API, as the person
who asked** (the call's bounded token: Stroma checks that call again against the model). `tickets.stats` says what the
service did, and `onEvent` counts the archives Stroma relays (`subscribe = ["node.archived"]`).

- [`capability.ts`](capability.ts): the definition (`capability()`): actions, inputs, permissions, what it may call back.
- [`capability.toml`](capability.toml): the manifest Stroma loads, **written by the SDK** (`npm run manifest`); the test
  fails when it is behind the definition.
- [`server.ts`](server.ts): `serve(tickets)`: signatures checked, each call ID run once, the webhooks.

## Run it

```bash
npm install
STROMA_SIGNING_SECRET_FILE=/run/secrets/tickets_signing STATE_DIR=/var/lib/tickets PORT=8090 npm start
stroma install capability.toml --url http://tickets:8090 --secret-file /run/secrets/tickets_signing
# → the [[capabilities.services]] entry for stroma.toml; restart the daemon, then:
stroma enable <space> tickets
stroma call tickets.open node=<space> title="Fix the header"
```

The Stroma test bench runs it from these sources in a `node:24` container (SDK series, [bench](../../../bench/README.md)).
