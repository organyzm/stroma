-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Authorization (stroma-authz, 04). Postgres is the source of truth: roles and
-- visibility live here; the OpenFGA tuples are derived from them and from the
-- ancestors table (authz_tuples mirrors what was written to OpenFGA).

-- One role per person and node, inherited by everything below the node.
CREATE TABLE role_grants (
    node       text NOT NULL REFERENCES nodes (key),
    subject    text NOT NULL,          -- full Matrix user ID, any homeserver
    role       text NOT NULL,
    granted_by text,
    call_id    text,
    at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (node, subject)
);
CREATE INDEX role_grants_by_subject ON role_grants (subject, node);

-- Visibility set on a node (private | internal | public); applies below it.
CREATE TABLE node_visibility (
    node       text PRIMARY KEY REFERENCES nodes (key),
    visibility text NOT NULL CHECK (visibility IN ('private', 'internal', 'public')),
    at         timestamptz NOT NULL DEFAULT now()
);

-- Changes of roles and visibility, read by the tuples writer and the room
-- membership worker, each at its own cursor (like the outbox).
CREATE TABLE authz_log (
    seq    bigserial PRIMARY KEY,
    at     timestamptz NOT NULL DEFAULT now(),
    change jsonb NOT NULL
);
CREATE TABLE authz_cursors (
    name       text PRIMARY KEY,
    cursor     bigint NOT NULL DEFAULT 0,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- The tuples written to OpenFGA (derived; rebuilt by `stroma authz compare --fix`).
CREATE TABLE authz_tuples (
    object   text NOT NULL,
    relation text NOT NULL,
    subject  text NOT NULL,
    PRIMARY KEY (object, relation, subject)
);

-- Small facts: the OpenFGA model in use, the one-time import of v0 power levels, the last comparison.
CREATE TABLE authz_meta (
    key   text PRIMARY KEY,
    value jsonb NOT NULL,
    at    timestamptz NOT NULL DEFAULT now()
);
