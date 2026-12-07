-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Requests from devices (stroma-requests, 05).
-- action_calls.actor_proof: how the entry checked the caller (NULL: the homeserver said so;
--   {"via":"device","device":…,"identity":"tofu"|"verified"}: an encrypted request checked by rule R3).
-- request_rooms: the encrypted command room of a person with Stroma's device (one person per room).
-- request_log: every request received from a device, once (idempotence by request ID per person), with
--   its outcome; the call it produced, if any, is in action_calls.
-- request_identities: the master key Stroma trusts for a person, and how (first use, emojis, a vouch).
ALTER TABLE action_calls ADD COLUMN actor_proof jsonb;

CREATE TABLE request_rooms (
    room_id    text PRIMARY KEY,
    user_id    text NOT NULL,
    created_by text NOT NULL CHECK (created_by IN ('stroma', 'person')),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX request_rooms_by_user ON request_rooms (user_id, created_at);

CREATE TABLE request_log (
    user_id    text NOT NULL,
    request_id text NOT NULL,
    event_id   text NOT NULL,
    room_id    text NOT NULL,
    device_id  text,
    action     text,
    status     text NOT NULL CHECK (status IN ('received', 'refused', 'done', 'held', 'failed')),
    code       text,
    reason     text,
    call_id    text,
    reply      jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, request_id)
);
CREATE INDEX request_log_by_time ON request_log (created_at);

CREATE TABLE request_identities (
    user_id    text PRIMARY KEY,
    master_key text NOT NULL,
    trust      text NOT NULL CHECK (trust IN ('tofu', 'verified')),
    how        text NOT NULL CHECK (how IN ('first_use', 'sas', 'vouch')),
    by_user    text,
    updated_at timestamptz NOT NULL DEFAULT now()
);
