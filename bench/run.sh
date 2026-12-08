#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The one entry point of the Stroma test bench, from the operations machine (SSH access to the server).
# Holds the bench lock shared with the Organyzm build bench (one bench run at a time on the server), then:
#   --deploy     copy the committed tree (git archive HEAD) to the server and install it (builds the daemon's image there)
#   --reset      erase the bench's data and install it again (same accounts)
#   (default)    run the BENCH series (bench/series/bench.py) on the server; --no-series to skip it
#   --series graph|bench|authz|requests|approval|capabilities|widgets|all   which series (default bench; graph =
#                series/graph.py, stroma-03; authz = series/authz.py, stroma-04; requests = series/requests.py, stroma-05;
#                approval = series/approval.py, stroma-06; capabilities = series/capabilities.py, stroma-07;
#                widgets = series/widgets.py on the server around series/widgets-browser.mjs here, with the local
#                headless Chromium, stroma-08; STROMA_WIDGETS_SHOTS=<dir> keeps its screenshots)
# Examples: bench/run.sh --deploy      bench/run.sh --series all      bench/run.sh --reset --no-series
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
set -a; . "$ROOT/bench/bench.conf"; set +a
DEPLOY=0; RESET=0; SERIES=1; WHICH=bench
while [ $# -gt 0 ]; do
  case "$1" in
    --deploy) DEPLOY=1 ;; --reset) RESET=1 ;; --no-series) SERIES=0 ;;
    --series) shift; WHICH=${1:-}; case "$WHICH" in bench|graph|authz|requests|approval|capabilities|widgets|all) ;; *) echo "--series bench|graph|authz|requests|approval|capabilities|widgets|all" >&2; exit 2 ;; esac ;;
    *) echo "usage: bench/run.sh [--deploy] [--reset] [--no-series] [--series bench|graph|authz|requests|approval|capabilities|widgets|all]" >&2; exit 2 ;;
  esac
  shift
done

if [ "${STROMA_BENCH_LOCKED:-}" != 1 ]; then
  exec 9>>"$STROMA_BENCH_LOCK"
  if ! flock -n 9; then
    echo "bench lock held by: $(cat "$STROMA_BENCH_LOCK.owner" 2>/dev/null || echo unknown); waiting..." >&2
    flock -w "${STROMA_BENCH_LOCK_WAIT:-5400}" 9 || { echo "bench lock: gave up waiting" >&2; exit 75; }
  fi
  echo "$(date -u +%H:%M:%S) pid $$ $ROOT stroma bench/run.sh $*" > "$STROMA_BENCH_LOCK.owner"
  export STROMA_BENCH_LOCKED=1 ORGANYZM_BENCH_LOCKED=1
  trap ': > "$STROMA_BENCH_LOCK.owner"' EXIT
fi

SSH="ssh -o BatchMode=yes $STROMA_BENCH_SSH"
REMOTE=$STROMA_BENCH_HOME/src
if [ "$DEPLOY" = 1 ]; then
  SHA=$(git -C "$ROOT" rev-parse HEAD)
  git -C "$ROOT" diff --quiet HEAD -- bench deploy crates Cargo.toml Cargo.lock \
    || echo "deploy: uncommitted changes are NOT deployed (git archive HEAD = $SHA)" >&2
  echo "deploy $SHA to $STROMA_BENCH_SSH:$REMOTE"
  git -C "$ROOT" archive --format=tar HEAD | $SSH "sudo bash -c '
    set -e; H=$STROMA_BENCH_HOME; mkdir -p \$H; chmod 711 \$H; rm -rf \$H/src.new; mkdir -p \$H/src.new
    tar --no-same-owner -C \$H/src.new -xf -; echo $SHA > \$H/src.new/.source-sha
    if [ -d \$H/src ]; then rm -rf \$H/src.old; mv \$H/src \$H/src.old; fi
    mv \$H/src.new \$H/src; bash \$H/src/bench/scripts/install.sh'"
fi
if [ "$RESET" = 1 ]; then
  $SSH "sudo bash $REMOTE/bench/scripts/reset.sh"
fi
if [ "$SERIES" = 1 ]; then
  rc=0
  if [ "$WHICH" = bench ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/bench.py" || rc=1; fi
  if [ "$WHICH" = graph ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/graph.py" || rc=1; fi
  if [ "$WHICH" = authz ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/authz.py" || rc=1; fi
  if [ "$WHICH" = requests ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/requests.py" || rc=1; fi
  if [ "$WHICH" = approval ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/approval.py" || rc=1; fi
  if [ "$WHICH" = capabilities ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/capabilities.py" || rc=1; fi
  if [ "$WHICH" = widgets ] || [ "$WHICH" = all ]; then
    # Server (prepare) -> this machine's headless Chromium -> server (finish). The plan holds short-lived OpenID
    # tokens of the test accounts: kept in a private temporary directory, removed at once.
    WT=$(mktemp -d); chmod 700 "$WT"
    $SSH "sudo python3 $REMOTE/bench/series/widgets.py prepare" > "$WT/prepare.out" || rc=1
    grep -v '^WIDGETS-PLAN ' "$WT/prepare.out" || true
    grep '^WIDGETS-PLAN ' "$WT/prepare.out" | cut -d' ' -f2- > "$WT/plan.json" || true
    SHOTS="${STROMA_WIDGETS_SHOTS:-}" node "$ROOT/bench/series/widgets-browser.mjs" "$WT/plan.json" > "$WT/browser.out" || true
    $SSH "sudo python3 $REMOTE/bench/series/widgets.py finish" < "$WT/browser.out" || rc=1
    rm -rf "$WT"
  fi
  exit $rc
fi
