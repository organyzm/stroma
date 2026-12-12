-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The installation by actions (stroma-17): the instance's own settings, changed by actions (the setup's state,
-- the kind set loaded by kinds.set, the model chosen by model.set), and the flows of actions (the default ones,
-- on or off, and those added by flow.create).
CREATE TABLE instance_settings (
    key         text PRIMARY KEY,
    value       jsonb NOT NULL,
    updated_by  text,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE instance_flows (
    name        text PRIMARY KEY,
    source      text NOT NULL CHECK (source IN ('default', 'created')),
    -- The flow's YAML (stroma.flow.v1) for the flows added; NULL for the default ones (shipped in the binary).
    document    text,
    enabled     boolean NOT NULL,
    created_by  text,
    updated_at  timestamptz NOT NULL DEFAULT now()
);
