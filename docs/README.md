# Stroma documentation

**Turn a Matrix space into an organisation. Actions are the key.** Each member has a command center where every action
starts and an Impulse room for what waits for them; rights flow down a tree of spaces; some actions wait for an
approval; agents act within what people delegate; everything is recorded.

The documentation is plain Markdown: read it here or on any Markdown viewer. Start with the
[introduction](introduction.md).

## Get started

- [Introduction](introduction.md): the ideas, for the people who run an organisation
- [For developers](developers.md): the same tour with the code
- [Installation guide](install.md): one command for the administrator, `stroma init`; then the owners set the
  organisation up in Element
- Tutorials, Acme Studio step by step ([index](tutorials/README.md)):
  1. [Install Stroma next to a homeserver](tutorials/01-install.md)
  2. [Create the organisation](tutorials/02-organisation.md)
  3. [Roles](tutorials/03-roles.md)
  4. [A capability in TypeScript](tutorials/04-capability-typescript.md)
  5. [An agent that works for Tom (MCP)](tutorials/05-mcp-agent.md)

## Understand

- [Actions](actions.md): every action is a folder; commands, categories, reads, composed actions, adding your own
- [Architecture](architecture.md): crates, the single write path, the graph, the Matrix projection
- [Authorization model](authz.md): roles, permissions, visibility, OpenFGA, room membership
- [Requests and trust](requests.md): command centers, rule R3, verifying Stroma
- [Approval and flows](approval.md): held calls, deciders, the flow format
- [Capabilities](capabilities.md): manifests, accounts, signed calls, webhooks
- [Widgets](widgets.md): the Actions widget (a screen per action), the Tree, capabilities' screens, `@matrix-stroma/widget-sdk`
- [Agents and MCP](mcp.md): agent accounts, delegations, the MCP server, OAuth 2.1
- [Matrix events](events.md): what Stroma writes in rooms
- [Transfer](transfer.md): moving a branch to another Stroma (signed package, new rooms, tombstones, rollback, purge)
- [Remote nodes](remote.md): a node whose parent is held by another Stroma (servers of an organisation, offer and acceptance, rights that come down, threshold)

## Build on Stroma

- [HTTP API and command line](api.md) ([OpenAPI description](openapi-v1.json))
- [`@matrix-stroma/sdk`](../sdk/README.md): TypeScript client and capabilities
- [`@matrix-stroma/widget-sdk`](../widgets/sdk/README.md)
- Examples: [send-email](../examples/capabilities/send-email) (Python), [tickets](../examples/capabilities/tickets)
  (TypeScript), [an import](../examples/import/acme.json)

## Run Stroma

- [Security and its limits](security.md)
- [Operations](operations.md): health, backups, rebuild, upgrades
- [Migration](migration.md): bringing an existing graph in
- [Test bench](../bench/README.md) and the [cold install trial](cold-install-trial.md)

## Project

- [Changes](../CHANGELOG.md) (0.1.0), [contributing](../CONTRIBUTING.md), [reporting a vulnerability](../SECURITY.md)
- Licenses: daemon and crates AGPL-3.0-or-later; SDKs, schemas and protocol Apache-2.0 ([README](../README.md#license))
