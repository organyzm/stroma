-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Capabilities (stroma-capabilities, 07): actions on the outside world served by HTTP endpoints.
-- capability_installs: a capability enabled (or disabled) on a node, for that node and everything below it; the
--   nearest row above a node decides (a lower row may disable what a higher one enabled). Several instances of one
--   capability may live side by side (instance name, "default" when not given).
-- capability_secrets: the account a capability uses, sealed (AEAD, key of the daemon's configuration, bound to its
--   row): per space (owner = node key, inherited below) or per user (owner = Matrix user ID). Only the field names are
--   readable; the values are opened only to be sent to the capability at call time.
-- capability_oauth_states: the state of a pending OAuth connection (one use, short-lived).
CREATE TABLE capability_installs (
    node          text NOT NULL REFERENCES nodes (key),
    capability    text NOT NULL,
    instance      text NOT NULL,
    enabled       boolean NOT NULL,
    settings      jsonb NOT NULL DEFAULT '{}'::jsonb,
    by_user       text,
    call_id       text,
    updated_at_ms bigint NOT NULL,
    PRIMARY KEY (node, capability, instance)
);
CREATE INDEX capability_installs_by_capability ON capability_installs (capability, instance);

CREATE TABLE capability_secrets (
    scope         text NOT NULL CHECK (scope IN ('space', 'user')),
    owner         text NOT NULL,
    capability    text NOT NULL,
    instance      text NOT NULL,
    sealed        bytea NOT NULL,
    fields        text[] NOT NULL,
    by_user       text,
    call_id       text,
    updated_at_ms bigint NOT NULL,
    PRIMARY KEY (scope, owner, capability, instance)
);

CREATE TABLE capability_oauth_states (
    state         text PRIMARY KEY,
    user_id       text NOT NULL,
    capability    text NOT NULL,
    created_at_ms bigint NOT NULL
);
