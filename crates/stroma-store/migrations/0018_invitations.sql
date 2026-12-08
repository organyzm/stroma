-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Invitations by e-mail (stroma-authz, oz-stroma-02b): an address only as a fingerprint (email_hash) and a hint,
-- the hash of the current one-time link (token_hash), an expiry; accepted (by the person signed in), or revoked.
CREATE TABLE invitations (
    id            text PRIMARY KEY,
    node          text NOT NULL REFERENCES nodes (key),
    role          text NOT NULL,
    email_hash    text NOT NULL,
    email_hint    text NOT NULL,
    token_hash    text NOT NULL,
    invited_by    text NOT NULL,
    state         text NOT NULL CHECK (state IN ('pending', 'accepted', 'revoked')),
    created_at_ms bigint NOT NULL,
    expires_at_ms bigint NOT NULL,
    sent          integer NOT NULL DEFAULT 1,
    accepted_by   text,
    settled_by    text,
    settled_at_ms bigint
);
CREATE INDEX invitations_pending ON invitations (node, email_hash) WHERE state = 'pending';
