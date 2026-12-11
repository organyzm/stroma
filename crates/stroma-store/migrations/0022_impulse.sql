-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The command center and Impulse (stroma-16): each person has two encrypted rooms with Stroma's device,
-- the command center (purpose 'command': the requests) and Impulse (purpose 'impulse': the approvals asked
-- and the news). The rooms recorded before are command centers.
ALTER TABLE request_rooms ADD COLUMN purpose text NOT NULL DEFAULT 'command'
    CHECK (purpose IN ('command', 'impulse'));
CREATE INDEX request_rooms_by_purpose ON request_rooms (user_id, purpose, created_at);
