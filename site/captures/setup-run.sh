#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The setup's screenshots and checks (stroma-17), on the Stroma test bench (operations machine; node, npm, chromium):
#   1. holds the bench lock;
#   2. deploys the committed tree with an overlay that names Lea and Tom owners ([setup] owners), on an empty bench;
#   3. creates the demo accounts (accounts.sh), then drives Element Web as Lea and Tom (setup.mjs);
#   4. deploys the bench again without the overlay and resets it: the other series find it as usual.
# Usage: site/captures/setup-run.sh [--keep]   (--keep: leave the bench with the overlay, for a look by hand)
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
KEEP=0; [ "${1:-}" = --keep ] && KEEP=1
set -a; . "$ROOT/bench/bench.conf"; set +a
SECRETS=${STROMA_SITE_SECRETS:-$HOME/.config/stroma-site/bench.json}
mkdir -p "$(dirname "$SECRETS")"; chmod 700 "$(dirname "$SECRETS")"
exec 9>>"$STROMA_BENCH_LOCK"
flock -w "${STROMA_BENCH_LOCK_WAIT:-3600}" 9 || { echo "bench lock: gave up waiting" >&2; exit 75; }
echo "$(date -u +%H:%M:%S) pid $$ $ROOT site/captures/setup-run.sh" > "$STROMA_BENCH_LOCK.owner"
export STROMA_BENCH_LOCKED=$STROMA_BENCH_LOCK
OV=$(mktemp -d)
final() {
  rm -rf "$OV"
  if [ "$KEEP" = 0 ]; then "$ROOT/bench/run.sh" --deploy --reset --no-series || echo "final deploy FAILED" >&2; fi
  : > "$STROMA_BENCH_LOCK.owner"
}
trap final EXIT
mkdir -p "$OV/config"
cat > "$OV/config/stroma.patch.toml" <<'EOF'
[setup]
owners = ["@lea:${STROMA_BENCH_DOMAIN}", "@tom:${STROMA_BENCH_DOMAIN}"]
EOF
"$ROOT/bench/run.sh" --deploy --reset --overlay "$OV" --no-series
"$HERE/accounts.sh" "$SECRETS"
[ -d "$HERE/node_modules/playwright-core" ] || (cd "$HERE" && npm ci --no-audit --no-fund)
rm -rf "${STROMA_SITE_PROFILES:-/tmp/stroma-site-profiles}"
(cd "$HERE" && STROMA_SITE_SECRETS=$SECRETS node setup.mjs)
