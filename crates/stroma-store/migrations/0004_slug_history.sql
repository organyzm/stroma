-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Former slugs: `old-slug~key` keeps resolving and is reported as former.
CREATE TABLE slug_history (
    key         text NOT NULL REFERENCES nodes (key),
    slug        text NOT NULL,
    replaced_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (key, slug)
);
