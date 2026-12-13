# Tutorial 5: an agent that works for Tom

An AI agent acts for a person through Stroma's MCP server, `/_stroma/mcp`: **never beyond that person's rights, and
only within what the person delegated** ([agents and MCP](../mcp.md)). Here, an agent account for Tom, its MCP token,
and the delegation Tom sends.

## 1. The agent's own account

An agent never uses a person's account. On your server, accounts `@stroma_agent_*` are agents (Stroma's exclusive
namespace: nobody else can hold such an ID). The operator creates one with the `as_token`; the registration carries
MSC4190, so the account gets no device and no password (`inhibit_login`):

```bash
curl -fsS -X POST -H "Authorization: Bearer $(sudo cat secrets/as_token)" \
  -d '{"type":"m.login.application_service","username":"stroma_agent_claude","inhibit_login":true}' \
  http://127.0.0.1:8008/_matrix/client/v3/register; echo
```

```json
{"user_id":"@stroma_agent_claude:acme.test","home_server":"acme.test"}
```

(Any other account, of any homeserver, may instead declare itself an agent with `agent.register`, and sign in with its
own password or SSO.)

## 2. Its MCP token, without a browser

An MCP client with a browser signs in by OAuth 2.1 (PKCE), with MAS or the account's own homeserver. An agent without a
browser exchanges a Matrix **OpenID token** of its account (RFC 8693). For an account of Stroma's namespace, the operator
asks the homeserver for it with the `as_token` (`user_id=`: the application service acting as its own account), then
hands the agent the MCP token, never the `as_token`:

```bash
AGENT=@stroma_agent_claude:acme.test
mcp_login() {
  OPENID=$(curl -fsS -X POST -H "Authorization: Bearer $(sudo cat secrets/as_token)" -d '{}' \
    "http://127.0.0.1:8008/_matrix/client/v3/user/$AGENT/openid/request_token?user_id=$AGENT" \
    | sed -E 's/.*"access_token":"([^"]+)".*/\1/')
  curl -fsS http://127.0.0.1:8009/_stroma/oauth/token \
    -d grant_type=urn:ietf:params:oauth:grant-type:token-exchange \
    -d subject_token=$OPENID \
    -d subject_token_type=urn:stroma:params:oauth:token-type:matrix-openid \
    -d matrix_server_name=acme.test | sed -E 's/.*"access_token":"([^"]+)".*/\1/' > agent.mcp
}
mcp_login
```

Stroma checks the OpenID token with `acme.test` (the account's own server). The MCP token (`stmcp_…`, one hour, no
refresh token in this grant) is valid on `/_stroma/mcp` only: do it again when it expires.

## 3. Talk MCP

```bash
mcp() { curl -fsS -D mcp.headers http://127.0.0.1:8009/_stroma/mcp \
  -H "Authorization: Bearer $(cat agent.mcp)" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  ${SESSION:+-H "Mcp-Session-Id: $SESSION"} -d "$1"; echo; }
mcp_start() {
  SESSION=
  mcp '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'
  SESSION=$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d: *//p' mcp.headers | tr -d '\r')
  mcp '{"jsonrpc":"2.0","method":"notifications/initialized"}'
}
mcp_start
mcp '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"whoami","arguments":{}}}'
```

`initialize` answers the server's instructions ("You act only for people who delegated actions to you…"); `whoami`
says the agent and its live delegations: `"delegations": []`. Calling for Tom is then refused:

```bash
mcp '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"call_action","arguments":{"action":"quotes.draft","input":{"node":"'$REDESIGN'","client":"Dupont Bakery","amount":800},"on_behalf_of":"@tom:acme.test"}}}'
```

```text
"isError": true, "structuredContent": {"code": "no_delegation", "error": "@tom:acme.test delegated nothing to @stroma_agent_claude:acme.test", "status": "refused"}
```

## 4. Tom delegates

A delegation names the agent, a space (it holds there and below), actions and a deadline. It is **sent from Tom's own
device** (`delegation.grant` is device-only in `stroma/default`), so Stroma needs its device in the command rooms:
`[requests]` ([install](../install.md#requests-from-devices-and-stromas-device-msc4190)). Without it, asked through the
API, it is denied:

```bash
as tom delegate @stroma_agent_claude:acme.test $REDESIGN quotes.draft space.create --duration 8h --note "homepage quotes"
```

```json
{
  "code": "denied",
  "error": "denied: delegation.grant only runs from a checked device: send it from your command center with Stroma",
  "status": "denied"
}
```

Turn requests on: a code for the verification page, a volume for the device's crypto store, and the section:

```bash
openssl rand -hex 16 > secrets/verify_code && chmod 600 secrets/verify_code && sudo chown 10001 secrets/verify_code
cat >> stroma.toml <<'EOF'

[requests]
enabled = true
identity = "verified"
store_path = "/var/lib/stroma/requests"
verify_code_file = "/config/secrets/verify_code"
EOF
```

In `compose.yaml`, add to the `stroma` service's `volumes:`

```yaml
      - stroma-requests:/var/lib/stroma
```

and under `volumes:` at the end

```yaml
  stroma-requests:
```

```bash
docker compose up -d && until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done; echo
sleep 5; docker compose logs stroma | grep -i device | tail -3
as tom delegate @stroma_agent_claude:acme.test $REDESIGN quotes.draft space.create --duration 8h --note "homepage quotes"
```

The grant is now held for Tom's confirmation from his device:

```json
{ "status": "held", "call_id": "…", "reason": "needs your own device: confirm it in Impulse (answer its poll, or reply approve)" }
```

Tom finds his command center and his Impulse room in Element (Stroma's device opened them when he got his role). He
verifies Stroma once (Verify on the member Stroma: the emojis also show on
`http://127.0.0.1:8009/_stroma/verify`, signed in with the code in `secrets/verify_code`, user `stroma`), then answers
the poll (or replies `approve`) under Stroma's message in Impulse: *Confirm from this device: Let an agent act for you…*. Or his own client sends the grant directly from his device:

```ts
import { commandRoom, fromMatrixJs } from "@matrix-stroma/sdk";
tom.withDevice(commandRoom({ client: fromMatrixJs(matrixClient), room: commandRoomId, ns: event_ns,
                             stroma: "@stroma_device:acme.test" }));
await tom.delegations.grant("@stroma_agent_claude:acme.test", redesign, ["quotes.draft", "space.create"], { duration: "8h" });
```

The daemon restarted: MCP tokens and sessions live in its memory, so the agent signs in again:

```bash
mcp_login && mcp_start
```

Once Tom confirmed:

```bash
as tom delegate list                                   # given: the live delegation, its id dlg_…
mcp '{"jsonrpc":"2.0","id":4,"method":"tools/list"}'   # quotes_draft and space_create are tools now
```

- The agent's `quotes_draft` runs **as Tom**: rights Tom loses, the agent loses at once.
- `quotes.send` (not delegated) waits for Tom's approval; `account.*`, `approval.decide`, `member.vouch`,
  `delegation.*` and `agent.*` never go through an agent.
- `as tom delegate revoke @stroma_agent_claude:acme.test` withdraws it; the agent's next call is refused.

Every call is in Tom's journal (`as tom calls`) with `actor.agent`.

Tom's confirmation from his verified device, and what follows it, run on Stroma's test bench (MCP series, M4-M8) with a
scripted Matrix client; this tutorial's other commands were run as written by the
[cold install trial](../cold-install-trial.md).
