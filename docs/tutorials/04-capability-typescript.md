# Tutorial 4: a capability in TypeScript

A **capability** is an action on the outside world served by your own HTTP endpoint; Stroma checks every call against
the model, then calls your endpoint, signed ([capabilities](../capabilities.md)). Acme writes `quotes`: members draft a
quote for a client, and sending it waits for an owner. It is written with [`@stroma/sdk`](../../sdk).

## 1. The SDK

Until `@stroma/sdk` is published, it is built from the repository cloned in [tutorial 1](01-install.md). Node 22.18 or
later; without Node on the machine, the `node:24` image does the same:

```bash
docker run --rm -v "$PWD/stroma:/src" -w /src/sdk node:24-bookworm-slim sh -c "npm ci && npm run build"
```

## 2. The capability

```bash
mkdir quotes
```

`quotes/package.json`:

```json
{
  "name": "acme-quotes",
  "private": true,
  "type": "module",
  "dependencies": { "@stroma/sdk": "file:../stroma/sdk" }
}
```

`quotes/quotes.ts`:

```ts
import { capability, fail } from "@stroma/sdk";

let next = 1;

export default capability({
  name: "quotes",
  summary: "Draft quotes for clients and send them.",
  actions: {
    draft: {
      summary: "Draft a quote.",
      requires: "contribute",                       // members and owners, where it is enabled
      input: { client: "string", amount: "number" },
      run({ input, actor }) {
        if (input.amount <= 0) fail("the amount must be positive");   // 4xx: failed, not retried
        return { number: `Q-${next++}`, client: input.client, amount: input.amount, by: actor.user };
      },
    },
    send: {
      summary: "Send a quote to the client.",
      requires: "contribute",
      approval: { by: "manage" },                    // a member's send waits for an owner
      input: { number: "string", to: "email" },
      run({ input }) {
        return { sent: input.number, to: input.to };
      },
    },
  },
});
```

`quotes/server.ts`:

```ts
import { serve } from "@stroma/sdk";
import quotes from "./quotes.ts";

const srv = await serve(quotes);   // PORT, STROMA_SIGNING_SECRET_FILE, STATE_DIR
console.error(`quotes listening on :${srv.port}`);
```

Install the dependency and write the manifest Stroma loads (`capability.toml`):

```bash
docker run --rm -v "$PWD:/w" -w /w/quotes node:24-bookworm-slim sh -c \
  "npm install && npx stroma-sdk manifest quotes.ts --out ."
cat quotes/capability.toml
```

## 3. Run it next to Stroma

A signing secret shared by Stroma and the service:

```bash
openssl rand -hex 32 > secrets/quotes_signing && chmod 600 secrets/quotes_signing && sudo chown 10001 secrets/quotes_signing
```

Add to `compose.yaml`, under `services:`:

```yaml
  quotes:
    image: node:24-bookworm-slim
    working_dir: /app/quotes
    command: ["node", "server.ts"]
    environment:
      PORT: "8090"
      STROMA_SIGNING_SECRET_FILE: /run/secrets/quotes_signing
      STATE_DIR: /state
    secrets: [quotes_signing]
    volumes:
      - ./quotes:/app/quotes:ro
      - ./stroma/sdk:/app/stroma/sdk:ro
      - ./stroma/widgets:/app/stroma/widgets:ro
      - quotes-state:/state
    restart: unless-stopped
```

to the `stroma` service's `volumes:`:

```yaml
      - ./quotes/capability.toml:/config/capabilities/quotes.toml:ro
```

and at the end, under `secrets:` and `volumes:`:

```yaml
  quotes_signing:
    file: ./secrets/quotes_signing
```

```yaml
  quotes-state:
```

```bash
docker compose up -d
docker compose exec stroma stroma install /config/capabilities/quotes.toml --url http://quotes:8090 \
  --secret-file /config/secrets/quotes_signing
```

`stroma install` checks the manifest as the daemon loads it (`quotes: 2 action(s): quotes.draft, quotes.send; account:
none`) and prints the entry to add to `stroma.toml`:

```toml
[[capabilities.services]]
manifest = "/config/capabilities/quotes.toml"
url = "http://quotes:8090"
signing_secret_file = "/config/secrets/quotes_signing"
```

Append it, then restart the daemon (it loads manifests at start-up):

```bash
docker compose restart stroma && until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done; echo
as lea actions quotes.draft          # its input schema: node, client, amount (and instance)
```

## 4. Enable it and call it

A capability holds where it is enabled, and below:

```bash
as lea enable $ACME quotes
as tom call quotes.draft node=$REDESIGN client="Dupont Bakery" amount=1200
```

```json
{
  "call_id": "01a2553b-da6e-74d7-bfef-a0b5ceaf94b1",
  "changes": [],
  "node": "website-redesign~hsrsar",
  "output": {
    "amount": 1200,
    "by": "@tom:acme.test",
    "client": "Dupont Bakery",
    "number": "Q-1"
  },
  "status": "done"
}
```

Stroma checked that Tom may `contribute` on Website redesign, then called `POST http://quotes:8090/actions/quotes.draft`
with a signature (`serve()` refuses a call without it, or older than five minutes) and a call ID (a retry gets the first
answer).

```bash
as tom call quotes.send node=$REDESIGN number=Q-1 to=contact@dupont.example     # held: waits for an owner
as lea approvals                                                                 # Lea sees it
as lea call quotes.send node=$REDESIGN number=Q-1 to=contact@dupont.example     # Lea is her own approver: done
as dupont call quotes.draft node=$HOMEPAGE client=Me amount=1                    # refused: a guest does not contribute
```

```text
"reason": "needs an approval: waiting for @lea:acme.test (manage)", "status": "held"
"approvals": [ { "action": "quotes.send", "actor": { "user": "@tom:acme.test" … }, "by": { "permission": "manage" }, "state": "pending" … } ]
"output": { "sent": "Q-1", "to": "contact@dupont.example" }, "status": "done"
"code": "refused", "error": "refused: @dupont:acme.test has guest on Homepage (here); contribute needs member or owner (node: homepage~chb1h1)"
```

Lea decides Tom's held call **from her own device**, in her encrypted command room (a reply `approve`), never with the
API alone: that needs `[requests]` ([install](../install.md#requests-from-devices-and-stromas-device-msc4190),
[approval](../approval.md)).

Next: [an agent for Tom](05-mcp-agent.md).
