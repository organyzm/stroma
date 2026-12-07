-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Matrix side of Stroma.
-- command_rooms: direct-message rooms where a person sends commands to @stroma (one person per room).
-- reconcile_findings: what reconciliation found in a room (a difference corrected, or only reported
-- when @stroma may not correct it, e.g. in an adopted room).
CREATE TABLE command_rooms (
    room_id    text PRIMARY KEY,
    user_id    text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX command_rooms_by_user ON command_rooms (user_id);

CREATE TABLE reconcile_findings (
    id         bigserial PRIMARY KEY,
    at         timestamptz NOT NULL DEFAULT now(),
    room_id    text NOT NULL,
    node_key   text,
    finding    text NOT NULL,
    detail     text NOT NULL,
    outcome    text NOT NULL CHECK (outcome IN ('fixed', 'reported'))
);
CREATE INDEX reconcile_findings_by_room ON reconcile_findings (room_id, at);
