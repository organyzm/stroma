-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Change outbox (stroma_graph::change, versioned) and its subscribers, each
-- with its own cursor (at-least-once delivery, replay by moving it back).
-- Writers take a transaction-level advisory lock before appending, so
-- sequence numbers follow commit order and a cursor never skips a change.
CREATE TABLE outbox (
    seq    bigserial PRIMARY KEY,
    at     timestamptz NOT NULL DEFAULT now(),
    change jsonb NOT NULL
);

CREATE TABLE subscribers (
    name       text PRIMARY KEY,
    cursor     bigint NOT NULL DEFAULT 0,
    updated_at timestamptz NOT NULL DEFAULT now()
);
