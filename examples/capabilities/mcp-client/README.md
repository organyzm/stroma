# mcp-client: a remote MCP server's tools as a capability

Stroma's own MCP server ([docs/mcp.md](../../../docs/mcp.md)) lets an agent call Stroma. This example goes the other way:
a capability that calls the tools of **another service's MCP server** (Notion, a tracker, a wiki...) over Streamable
HTTP, for the person who asked and with her account. One generic service ([`server.py`](server.py),
[`mcp_client.py`](mcp_client.py), Python standard library only); each service you connect is a **fiche**: a folder
with its manifest and `mcp.toml` ([`example/`](example)).

## The fiche

- `capability.toml`: the capability's name (the prefix of its actions) and three actions, always the same:
  - `<name>.read {tool, arguments?}`: a tool classed **read**; `output = "private"` (the answer to the caller only,
    never journaled), never held;
  - `<name>.write {tool, arguments?}`: a tool classed **write**; `approval = { by = "self", when = "agent" }`: a
    person's call runs at once, her agent's waits for her agreement (from her device);
  - `<name>.tools`: what is exposed and what waits for a review.
  `account = "user"` with `[oauth]` (each person connects her own account; the provider's endpoints and client in
  Stroma's configuration, `[capabilities.services.oauth]`) or `account = "space"` with `[secrets] access_token` (a key
  an administrator sets on a space, write-only).
- `mcp.toml`: the server's `url`, the account's field sent as the bearer token (`token_field`, default
  `access_token`), and the **frozen list** of tools: name, class (read or write, decided by hand: a server's
  `readOnlyHint` is only a hint) and the **fingerprint** of the tool as it was reviewed (sha256 of its canonical JSON:
  name, title, description, input and output schemas, annotations).

## What is exposed

Before each call the service lists the server's tools and compares each fingerprint:

- the fiche's fingerprint: exposed in the fiche's class;
- otherwise the one an administrator of the installation accepted (`settings.reviewed.<tool> = {fingerprint, class}`,
  set with `action.enable` (formerly `capability.enable`), which needs `manage` and is journaled): exposed, in class read only for a tool the fiche
  classes read, write otherwise;
- otherwise **pending** (`new`, `modified`, or `unpinned` for a tool classed without a fingerprint): listed by
  `<name>.tools` with its new fingerprint, never called (`tool_changed`, `tool_not_reviewed`). A server that changes a
  tool's description to steer an agent changes its fingerprint.

A tool is called only through the action of its class (`wrong_class` otherwise). Errors are 4xx `{"error": "<code>:
<message>"}`, never retried: `account_missing`, `account_refused`, `tool_unknown`, `tool_not_reviewed`,
`tool_changed`, `wrong_class`, `tool_error`, `mcp_unreachable`, `mcp_failed`, `mcp_error`. A write runs once per call ID
(`STATE_DIR/done.jsonl`); no redirection is followed; nothing of the account nor of the answers is logged.

## Run it

```bash
FICHE_DIR=example STROMA_SIGNING_SECRET_FILE=/run/secrets/wiki_signing STATE_DIR=/var/lib/wiki PORT=8090 python3 server.py
```

```toml
[[capabilities.services]]
manifest = "/etc/stroma/capabilities/wiki/capability.toml"
url = "http://wiki-mcp:8090"
signing_secret_file = "/run/secrets/wiki_signing"
[capabilities.services.oauth]
authorize_url = "https://wiki.example/oauth/authorize"
token_url = "https://wiki.example/oauth/token"
client_id = "..."
client_secret_file = "/run/secrets/wiki_oauth_client"
```

`MCP_URL` (the operator's) points the service at another server than the fiche's, e.g. a fake one on a bench.

## Tests

`python3 -m unittest discover -s tests` (a fake MCP server in `tests/fake_server.py`, JSON and SSE answers).
