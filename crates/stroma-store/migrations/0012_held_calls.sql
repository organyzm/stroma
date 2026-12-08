-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Suspended calls (stroma-actions, 06): a call the Gate held until someone who holds the right decides.
-- held_calls: the call (who asked, its input, the node, who may decide, until when), its state
--   (pending, approved, running, done, failed, rejected, expired, cancelled), the decision (who, when, from which
--   device) and the flow orchestrating the wait (its name and its own state). The call itself is in action_calls
--   (status held, then done, failed or denied), written in the same transaction.
-- held_log: the history of each held call (held, solicited, reminded, approved, rejected, refused, expired, ...).
-- held_solicitations: the messages asking a person to decide; a reply to one of them is a decision on that call.
CREATE TABLE held_calls (
    call_id       text PRIMARY KEY,
    action        text NOT NULL,
    actor         jsonb NOT NULL,
    input         jsonb NOT NULL,
    node_key      text,
    approver      jsonb NOT NULL,
    reason        text NOT NULL,
    state         text NOT NULL CHECK (state IN ('pending', 'approved', 'running', 'done', 'failed', 'rejected',
                                                 'expired', 'cancelled')),
    held_at_ms    bigint NOT NULL,
    expires_at_ms bigint NOT NULL,
    decided_by    jsonb,
    decided_at_ms bigint,
    note          text,
    output        jsonb,
    flow          text NOT NULL,
    flow_state    jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at_ms bigint NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX held_calls_open ON held_calls (held_at_ms) WHERE state IN ('pending', 'approved', 'running');

CREATE TABLE held_log (
    id         bigserial PRIMARY KEY,
    call_id    text NOT NULL,
    at_ms      bigint NOT NULL,
    event      text NOT NULL,
    by_user    text,
    detail     text,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX held_log_by_call ON held_log (call_id, id);

CREATE TABLE held_solicitations (
    event_id text PRIMARY KEY,
    call_id  text NOT NULL,
    user_id  text NOT NULL,
    room_id  text NOT NULL,
    at_ms    bigint NOT NULL
);
CREATE INDEX held_solicitations_by_user ON held_solicitations (user_id, at_ms);
