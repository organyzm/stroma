-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Remote nodes (stroma-13, part B, docs/remote.md): a node whose parent is held by another Stroma. The link is declared
-- on both sides (the parent's offer, the child's acceptance, each signed with its Stroma's transfer key); the child's
-- Stroma asks the parent's for the roles that come down, and applies them on the child node (role_grants rows whose
-- call_id is "remote:<link>").

-- The servers of an organisation, written by an owner of its root: a link is offered only to one of them, and its
-- public key is the one listed here.
CREATE TABLE remote_servers (
    root        text NOT NULL REFERENCES nodes (key),
    server_name text NOT NULL,
    public_key  text NOT NULL,
    added_by    text NOT NULL,
    at_ms       bigint NOT NULL,
    PRIMARY KEY (root, server_name)
);

-- One link, as each side sees it. The same id on both sides (the offer's).
--   side parent: node = the parent here, remote_node = the child at the peer (known once confirmed);
--   side child:  node = the child here,  remote_node = the parent at the peer, peer_url = where to ask it.
CREATE TABLE remote_links (
    id            text PRIMARY KEY,
    side          text NOT NULL CHECK (side IN ('parent', 'child')),
    node          text NOT NULL REFERENCES nodes (key),
    peer_server   text NOT NULL,
    peer_key      text NOT NULL,
    peer_url      text,
    remote_node   text,
    op            text NOT NULL CHECK (op IN ('create', 'move')),
    state         text NOT NULL CHECK (state IN ('offered', 'active', 'unlinked', 'expired')),
    by_user       text NOT NULL,
    offer         jsonb NOT NULL,
    expires_at_ms bigint,
    -- Child side: the last valid answer of the parent; parent side: the last request answered.
    last_ok_ms    bigint,
    last_error    text,
    -- Child side: the remote roles are withdrawn (the parent silent beyond the threshold, or refusing).
    stale         boolean NOT NULL DEFAULT false,
    -- Child side: the roles last received ([{"user", "role"}]).
    roles         jsonb NOT NULL DEFAULT '[]'::jsonb,
    created_at_ms bigint NOT NULL,
    updated_at_ms bigint NOT NULL
);
CREATE INDEX remote_links_by_node ON remote_links (node);
