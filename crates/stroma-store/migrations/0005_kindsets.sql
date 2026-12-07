-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Kind sets (kinds/*.yaml as JSON). At most one is active.
CREATE TABLE kindsets (
    name       text PRIMARY KEY,
    version    bigint NOT NULL,
    body       jsonb NOT NULL,
    active     boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX kindsets_one_active ON kindsets (active) WHERE active;
