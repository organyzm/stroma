#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Reset the Stroma test bench (root, on the server): stop it, erase its data (Postgres: Synapse, MAS, OpenFGA,
# Stroma; Synapse media; the crypto store of Stroma's device), then install it again: the same secrets, the same test accounts and passwords, empty rooms.
# Run from the operations machine with: bench/run.sh --reset
set -euo pipefail
. "$(dirname "$0")/common.sh"
dc down --remove-orphans --timeout 20
# The crypto store of Stroma's device goes too: its device no longer exists on the new homeserver.
rm -rf "$H/data/postgres" "$H/data/synapse" "$H/data/stroma"
# The data of a developer's overlay services (compose.overlay.yaml keeps them under data/overlay) go with the rest.
rm -rf "$H/data/overlay"
# MAS's database goes with Postgres: a core MAS account (STROMA_SENDER_MAS) is created again by install.sh.
rm -f "$H/state/core-account"
echo "stroma bench data erased"
exec bash "$B/scripts/install.sh"
