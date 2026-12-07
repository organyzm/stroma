-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Inbox of application-service transactions (moved here from stroma-daemon/src/inbox.rs, stroma-02).
-- IF NOT EXISTS: databases created by stroma-02 already have the two tables.
-- One SQL transaction per Matrix transaction: the transaction ID and its events are written together,
-- so the homeserver's acknowledgement means "durably recorded". seq gives the order of arrival;
-- processed_at is set by the daemon's inbox worker (attempts and last_error on failures).
CREATE TABLE IF NOT EXISTS appservice_txn (
    txn_id      text PRIMARY KEY,
    received_at timestamptz NOT NULL DEFAULT now(),
    event_count integer NOT NULL
);
CREATE TABLE IF NOT EXISTS appservice_event (
    event_id     text PRIMARY KEY,
    txn_id       text NOT NULL REFERENCES appservice_txn (txn_id),
    room_id      text,
    event_type   text,
    sender       text,
    state_key    text,
    event        jsonb NOT NULL,
    received_at  timestamptz NOT NULL DEFAULT now(),
    processed_at timestamptz
);
ALTER TABLE appservice_event ADD COLUMN IF NOT EXISTS seq bigserial;
ALTER TABLE appservice_event ADD COLUMN IF NOT EXISTS attempts integer NOT NULL DEFAULT 0;
ALTER TABLE appservice_event ADD COLUMN IF NOT EXISTS last_error text;
DROP INDEX IF EXISTS appservice_event_unprocessed;
CREATE INDEX IF NOT EXISTS appservice_event_pending ON appservice_event (seq) WHERE processed_at IS NULL;
