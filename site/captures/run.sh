#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The site's screenshots, from scratch, on the Stroma test bench (operations machine; needs node, npm and chromium):
#   1. holds the bench lock (the same as bench/run.sh: one run at a time on the bench);
#   2. resets the bench (bench/run.sh --reset --no-series: empty rooms, the bench's own accounts unchanged);
#   3. creates the demo accounts (accounts.sh: lea, tom, dupont, claude; passwords in a private file, never committed);
#   4. builds Acme Studio and drives Element Web as each person (capture.mjs), screenshots into site/img/raw/;
#   5. resets the bench again (--no-final-reset to keep the scenario for a look by hand), so that the demo accounts
#      and their rooms are gone and the other series find the bench as usual.
# Usage: site/captures/run.sh [--no-reset] [--no-final-reset] [-- <capture.mjs options>]
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
RESET=1; FINAL=1
while [ $# -gt 0 ]; do
  case "$1" in --no-reset) RESET=0 ;; --no-final-reset) FINAL=0 ;; --) shift; break ;; *) echo "usage: $0 [--no-reset] [--no-final-reset] [-- options]" >&2; exit 2 ;; esac
  shift
done
set -a; . "$ROOT/bench/bench.conf"; set +a
SECRETS=${STROMA_SITE_SECRETS:-$HOME/.config/stroma-site/bench.json}
mkdir -p "$(dirname "$SECRETS")"; chmod 700 "$(dirname "$SECRETS")"

exec 9>>"$STROMA_BENCH_LOCK"
flock -w "${STROMA_BENCH_LOCK_WAIT:-3600}" 9 || { echo "bench lock: gave up waiting" >&2; exit 75; }
echo "$(date -u +%H:%M:%S) pid $$ $ROOT site/captures/run.sh" > "$STROMA_BENCH_LOCK.owner"
export STROMA_BENCH_LOCKED=$STROMA_BENCH_LOCK
final() { if [ "$FINAL" = 1 ]; then "$ROOT/bench/run.sh" --reset --no-series || echo "final reset FAILED" >&2; fi; : > "$STROMA_BENCH_LOCK.owner"; }
trap final EXIT

[ "$RESET" = 1 ] && "$ROOT/bench/run.sh" --reset --no-series
"$HERE/accounts.sh" "$SECRETS"
[ -d "$HERE/node_modules/playwright-core" ] || (cd "$HERE" && npm ci --no-audit --no-fund)
# A new bench is a new homeserver: the browser profiles of the previous run (their devices) are gone with it.
if [ "$RESET" = 1 ]; then rm -rf "${STROMA_SITE_PROFILES:-/tmp/stroma-site-profiles}" "${STROMA_SITE_STATE:-/tmp/stroma-site-state.json}"; fi
(cd "$HERE" && STROMA_SITE_SECRETS=$SECRETS node capture.mjs "$@")
(cd "$HERE" && node optimize.mjs && node ../build.mjs)
