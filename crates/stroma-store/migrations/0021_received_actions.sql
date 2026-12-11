-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Everything is an action (stroma-15): the steps of a composed action are journaled under its call (parent_call);
-- actions received as packages (action.create): the uploads waiting for their call, and the actions added.
ALTER TABLE action_calls ADD COLUMN parent_call text;
CREATE INDEX action_calls_parent ON action_calls (parent_call) WHERE parent_call IS NOT NULL;

CREATE TABLE action_uploads (
    id      text PRIMARY KEY,
    user_id text NOT NULL,
    bytes   bytea NOT NULL,
    at_ms   bigint NOT NULL
);
CREATE INDEX action_uploads_at ON action_uploads (at_ms);

CREATE TABLE received_actions (
    id            text PRIMARY KEY,
    version       integer NOT NULL,
    package       bytea NOT NULL,
    created_by    text NOT NULL,
    created_at_ms bigint NOT NULL,
    updated_by    text,
    updated_at_ms bigint NOT NULL
);
