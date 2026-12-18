-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Levels of agreement (oz-confirmations).
-- held_calls.level: what a decision needs: device (a person's verified device, rule R3: every device-only
--   action, and every approval rule without confirm: server) or server (her session is enough: an
--   application without a verified device, a linked channel answering for her). Rows before: device.
-- standing_approvals: agreements given for good ("always allow here"): user's agent may do action on
--   node_key and below it (down to a barrier) without asking her again; level server only; taken back by
--   approval.forget.
-- channel_asks: what the connector of channels asked a linked person in her private conversation (a
--   held call waiting for her, or the choices of a message with buttons), so that her answer (a word, a
--   quote, a reaction) finds its question, and a question is asked once.
ALTER TABLE held_calls ADD COLUMN level text NOT NULL DEFAULT 'device' CHECK (level IN ('device', 'server'));

CREATE TABLE standing_approvals (
    id         text PRIMARY KEY,
    user_id    text NOT NULL,
    action     text NOT NULL,
    node_key   text NOT NULL,
    call_id    text NOT NULL,
    at_ms      bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, action, node_key)
);
CREATE INDEX standing_approvals_by_user ON standing_approvals (user_id, at_ms DESC);

CREATE TABLE channel_asks (
    id          text PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('confirm', 'choice')),
    call_id     text,
    platform    text NOT NULL,
    channel     text NOT NULL,
    place       text NOT NULL DEFAULT '',
    external_id text NOT NULL,
    user_id     text,
    message_key text,
    room_id     text,
    event_id    text,
    options     jsonb NOT NULL DEFAULT '[]'::jsonb,
    level       text,
    state       text NOT NULL DEFAULT 'open',
    at_ms       bigint NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX channel_asks_once ON channel_asks (call_id, platform, external_id) WHERE call_id IS NOT NULL;
CREATE INDEX channel_asks_open ON channel_asks (channel, place, external_id, at_ms DESC) WHERE state = 'open';
