-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Agents and their delegations, and the OAuth clients of the MCP server (stroma-mcp, stroma-10).

-- The agent's own account when an agent acted for the person named in `actor` (a delegation).
ALTER TABLE action_calls ADD COLUMN actor_agent text;
CREATE INDEX action_calls_by_agent ON action_calls (actor_agent, at_ms DESC) WHERE actor_agent IS NOT NULL;

-- Accounts that declared themselves agents (agent.register). Accounts of Stroma's namespace
-- (@<user_prefix>agent_*) and the configuration's [agents] users are agents without a row.
CREATE TABLE agents (
    user_id    text PRIMARY KEY,
    how        text NOT NULL,
    call_id    text,
    at_ms      bigint NOT NULL
);

-- What a person delegated to an agent: actions (names or patterns) on a node and below, until a deadline.
-- Sent by the person from a checked device (delegation.grant is device-only); never more than the person's
-- rights, which the Authorizer checks at every call.
CREATE TABLE delegations (
    id            text PRIMARY KEY,
    delegator     text NOT NULL,
    agent         text NOT NULL,
    node_key      text NOT NULL,
    actions       jsonb NOT NULL,
    note          text,
    created_at_ms bigint NOT NULL,
    expires_at_ms bigint NOT NULL,
    revoked_at_ms bigint,
    revoked_by    text,
    call_id       text NOT NULL
);
CREATE INDEX delegations_by_pair ON delegations (agent, delegator);
CREATE INDEX delegations_by_delegator ON delegations (delegator);

-- OAuth 2.1 clients of the MCP server (dynamic registration, RFC 7591: public clients, PKCE).
CREATE TABLE oauth_clients (
    client_id     text PRIMARY KEY,
    name          text,
    redirect_uris jsonb NOT NULL,
    created_at_ms bigint NOT NULL
);

-- Refresh tokens (SHA-256 of the token only), rotated at every use.
CREATE TABLE oauth_refresh_tokens (
    token_hash    text PRIMARY KEY,
    client_id     text NOT NULL,
    account       text NOT NULL,
    resource      text NOT NULL,
    scope         text NOT NULL,
    expires_at_ms bigint NOT NULL,
    used_at_ms    bigint
);
CREATE INDEX oauth_refresh_by_account ON oauth_refresh_tokens (account);
