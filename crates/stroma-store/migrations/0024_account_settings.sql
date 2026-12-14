-- SPDX-License-Identifier: AGPL-3.0-or-later
-- A person's own account of a capability may carry settings that are not secret (oz-stroma-23: her AI's provider and
-- model with her key), readable back by her (GET /accounts) and sent instead of the installation's settings when her
-- account is the one a call uses (account = "user_or_space"). NULL for every other account.
ALTER TABLE capability_secrets ADD COLUMN settings jsonb;
