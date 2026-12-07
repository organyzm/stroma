#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The daemon's journal on the bench (structured lines, one per transaction and per event), from the operations machine.
# Usage: bench/journal.sh [lines]   (default 40). Read-only: no lock needed.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
set -a; . "$ROOT/bench/bench.conf"; set +a
ssh -o BatchMode=yes "$STROMA_BENCH_SSH" "sudo bash -c '. $STROMA_BENCH_HOME/src/bench/scripts/common.sh; dc logs --no-color --no-log-prefix --tail ${1:-40} stroma'"
