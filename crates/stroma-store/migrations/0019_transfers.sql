-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Transfers of a branch between two Stroma (stroma-13, docs/transfer.md). On the source: the branch exported (frozen:
-- its root archived, restoring refused), then closed (tombstones in its rooms) or rolled back, then purged. On the
-- destination: the package imported (same keys), its new rooms named in a signed receipt.
CREATE TABLE transfers (
    package_id     text PRIMARY KEY,
    direction      text NOT NULL CHECK (direction IN ('out', 'in')),
    root           text NOT NULL REFERENCES nodes (key),
    state          text NOT NULL CHECK (state IN ('exported', 'frozen', 'imported', 'closed', 'rolled_back', 'purged')),
    by_user        text NOT NULL,
    -- The other side's server name and public key (the destination's once a receipt closed the transfer).
    peer           text,
    peer_key       text,
    -- The root's own archive flag before the freeze (rolled back to it).
    was_archived   boolean NOT NULL DEFAULT false,
    package_sha256 text NOT NULL,
    -- node key -> {"old": room, "new": room}
    rooms          jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at_ms  bigint NOT NULL,
    closed_at_ms   bigint,
    updated_at_ms  bigint NOT NULL
);
CREATE INDEX transfers_by_root ON transfers (root);

-- The journal of the branch on the source, brought by the package (action, actor, status, time; never an input).
CREATE TABLE transfer_history (
    package_id text NOT NULL REFERENCES transfers (package_id),
    seq        integer NOT NULL,
    entry      jsonb NOT NULL,
    PRIMARY KEY (package_id, seq)
);

-- The room a transferred node had on the source: its new room names it as predecessor (m.room.create).
CREATE TABLE node_predecessors (
    node    text PRIMARY KEY REFERENCES nodes (key),
    room_id text NOT NULL
);
