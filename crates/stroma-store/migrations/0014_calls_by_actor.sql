-- SPDX-License-Identifier: AGPL-3.0-or-later
-- A person's own calls, newest first (stroma-09: GET /_stroma/v1/calls).
CREATE INDEX action_calls_by_actor ON action_calls (actor, at_ms DESC, call_id DESC);
