-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Parent edges. A node may have several parents; position orders them (the
-- first is the carrier) and is kept when a parent is replaced by a move.
CREATE TABLE edges (
    child      text NOT NULL REFERENCES nodes (key),
    parent     text NOT NULL REFERENCES nodes (key),
    position   integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (child, parent),
    UNIQUE (child, position),
    CHECK (child <> parent)
);
CREATE INDEX edges_parent ON edges (parent);
