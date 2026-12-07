-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Ancestors table: every (node, ancestor) pair at any depth, with the number of
-- distinct paths between them. Kept in step with edges by difference (see
-- src/ancestors.rs): adding an edge adds paths, removing it subtracts them, a
-- pair reached by no path any more is deleted. paths may be 0 only inside the
-- statement pair that deletes it.
CREATE TABLE ancestors (
    node     text NOT NULL REFERENCES nodes (key),
    ancestor text NOT NULL REFERENCES nodes (key),
    paths    bigint NOT NULL CHECK (paths >= 0),
    PRIMARY KEY (node, ancestor),
    CHECK (node <> ancestor)
);
CREATE INDEX ancestors_by_ancestor ON ancestors (ancestor, node);
