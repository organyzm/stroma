-- SPDX-License-Identifier: AGPL-3.0-or-later
-- stroma-20 (stroma-channels): nodes linked to places of outside chat services (Discord, Signal, ...).
-- A channel is an account of the connector, named by the configuration ([[channels.accounts]] id); a
-- platform is its service (identities hold for every account of one service).

-- A place of a channel linked to a node (several places per node are allowed by the schema, not offered).
CREATE TABLE channel_links (
    id            text PRIMARY KEY,               -- chl_…
    node_key      text NOT NULL,
    channel       text NOT NULL,                  -- the connector's account (configuration id)
    place         text NOT NULL,                  -- the outside place (a channel ID, a group ID)
    place_name    text NOT NULL DEFAULT '',
    host          text,                           -- the host the place lives in (Discord: a server)
    created_place boolean NOT NULL DEFAULT false, -- made by the connector (channel.create_place)
    created_by    text NOT NULL,                  -- full Matrix ID: who linked it
    call_id       text NOT NULL,
    created_at_ms bigint NOT NULL,
    ended_at_ms   bigint,                         -- channel.unlink, or the node archived
    ended_by      text,
    data          jsonb NOT NULL DEFAULT '{}'::jsonb  -- what the adapter keeps for the place (no secret)
);
CREATE UNIQUE INDEX channel_links_live_place ON channel_links (channel, place) WHERE ended_at_ms IS NULL;
CREATE INDEX channel_links_by_node ON channel_links (node_key) WHERE ended_at_ms IS NULL;

-- A person of an outside service linked to her Matrix account; the session the connector holds for her
-- (device "<Channel> (connector)") sealed, never readable back.
CREATE TABLE channel_identities (
    platform      text NOT NULL,
    external_id   text NOT NULL,                  -- stable: Signal's ACI (never the number), Discord's user ID
    user_id       text NOT NULL,                  -- full Matrix ID, any homeserver
    device_id     text NOT NULL,
    session       bytea NOT NULL,                 -- sealed (ChaCha20-Poly1305, bound to platform:external_id)
    name          text NOT NULL DEFAULT '',
    call_id       text NOT NULL,
    created_at_ms bigint NOT NULL,
    PRIMARY KEY (platform, external_id)
);
CREATE INDEX channel_identities_by_user ON channel_identities (user_id);

-- A session got from the sign-in, waiting for identity.bind (confirmed from the person's device).
CREATE TABLE channel_pending (
    id            text PRIMARY KEY,               -- clp_…
    platform      text NOT NULL,
    external_id   text NOT NULL,
    name          text NOT NULL DEFAULT '',
    user_id       text NOT NULL,
    device_id     text NOT NULL,
    session       bytea NOT NULL,                 -- sealed, bound to the pending id
    expires_at_ms bigint NOT NULL
);

-- A host (Discord: a server) the connector's account was installed in, attached to a node.
CREATE TABLE channel_hosts (
    channel       text NOT NULL,
    host          text NOT NULL,
    node_key      text NOT NULL,
    created_by    text NOT NULL,
    call_id       text NOT NULL,
    created_at_ms bigint NOT NULL,
    PRIMARY KEY (channel, host)
);
CREATE INDEX channel_hosts_by_node ON channel_hosts (node_key);

-- One-time links (linking a person, choosing the node of a place, a sign-in with the service): only the
-- SHA-256 of the token is kept.
CREATE TABLE channel_tokens (
    hash          text PRIMARY KEY,
    kind          text NOT NULL,
    channel       text NOT NULL,
    data          jsonb NOT NULL,
    expires_at_ms bigint NOT NULL,
    used_at_ms    bigint
);

-- Messages written on both sides: an outside message and its Matrix event (edits, deletions,
-- reactions, replies follow it).
CREATE TABLE channel_messages (
    channel       text NOT NULL,
    place         text NOT NULL,                  -- '' for a private conversation
    external_id   text NOT NULL,
    event_id      text NOT NULL,
    room_id       text NOT NULL,
    sender        text NOT NULL,                  -- the Matrix account that wrote it
    at_ms         bigint NOT NULL,
    PRIMARY KEY (channel, place, external_id)
);
CREATE INDEX channel_messages_by_event ON channel_messages (event_id);

-- The organisation of a person's private conversation with a channel (!org).
CREATE TABLE channel_private (
    platform      text NOT NULL,
    external_id   text NOT NULL,
    org_key       text NOT NULL,
    PRIMARY KEY (platform, external_id)
);
