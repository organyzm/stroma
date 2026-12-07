-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Journal of action calls (stroma-actions): one row per call, whatever its
-- outcome. A done call is written in the same transaction as its changes.
CREATE TABLE action_calls (
    call_id    text PRIMARY KEY,
    action     text NOT NULL,
    actor      text NOT NULL,
    actor_kind text NOT NULL,
    input      jsonb NOT NULL,
    status     text NOT NULL CHECK (status IN ('rejected', 'refused', 'denied', 'held', 'done', 'failed')),
    reason     text,
    output     jsonb,
    at_ms      bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX action_calls_by_time ON action_calls (created_at);
CREATE INDEX action_calls_held ON action_calls (call_id) WHERE status = 'held';
