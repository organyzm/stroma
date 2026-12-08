-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Aliases (oz-stroma-01, D46): former identifiers of imported nodes (`stroma import`). An alias resolves its node
-- after keys and `slug~key`; it is unique across the graph and never moves to another node.
CREATE TABLE node_aliases (
    alias      text PRIMARY KEY,
    key        text NOT NULL REFERENCES nodes (key),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX node_aliases_by_key ON node_aliases (key);
