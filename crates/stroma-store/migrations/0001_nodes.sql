-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Nodes of the graph. Postgres is the source of truth; Matrix is a projection.
CREATE TABLE nodes (
    key         text PRIMARY KEY,
    slug        text NOT NULL,
    name        text NOT NULL,
    kind        text NOT NULL,
    archived    boolean NOT NULL DEFAULT false,
    hydration   text NOT NULL DEFAULT 'dormant' CHECK (hydration IN ('dormant', 'requested', 'ready')),
    room_id     text,
    room_origin text CHECK (room_origin IN ('created', 'adopted')),
    version     bigint NOT NULL DEFAULT 1,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CHECK ((hydration = 'ready') = (room_id IS NOT NULL)),
    CHECK ((room_id IS NULL) = (room_origin IS NULL))
);
CREATE UNIQUE INDEX nodes_room_id ON nodes (room_id) WHERE room_id IS NOT NULL;
CREATE INDEX nodes_archived ON nodes (key) WHERE archived;
