# Tutorials: Acme Studio

Acme Studio builds websites for clients. Lea runs the studio, Tom works on projects, Ms Dupont is a client. These
tutorials install Stroma on one machine and build Acme's organisation, its roles, a capability and an agent, with
commands run as written (see the [cold install trial](../cold-install-trial.md)).

1. [Install Stroma next to a homeserver](01-install.md): a throwaway Synapse, Postgres and Stroma with Docker Compose.
2. [Create the organisation](02-organisation.md): the tree of spaces with the `stroma` command line.
3. [Roles](03-roles.md): who can do what, and why.
4. [A capability in TypeScript](04-capability-typescript.md): `quotes`, written with `@matrix-stroma/sdk`, a call held for an owner.
5. [An agent that works for Tom](05-mcp-agent.md): an agent account, its MCP token, Tom's delegation.

Each tutorial reuses the directory and shell variables of the previous ones.
