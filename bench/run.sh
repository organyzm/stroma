#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The one entry point of the Stroma test bench, from the operations machine (SSH access to the server).
# Which bench: --conf <file> (or STROMA_BENCH_CONF), default bench/bench.conf (the Stroma bench); bench/oz-stroma.conf is
# the second stack, Organyzm on Stroma. Each bench has its own lock (STROMA_BENCH_LOCK in its conf): one run at a time
# per bench, two benches side by side. Holds that lock, then:
#   --deploy     copy the committed tree (git archive HEAD) to the server and install it (builds the daemon's image there)
#   --reset      erase the bench's data and install it again (same accounts)
#   (default)    run the BENCH series (bench/series/bench.py) on the server; --no-series to skip it
#   --series graph|bench|authz|requests|approval|capabilities|widgets|all   which series (default bench; graph =
#                series/graph.py, stroma-03; authz = series/authz.py, stroma-04; requests = series/requests.py, stroma-05;
#                approval = series/approval.py, stroma-06; capabilities = series/capabilities.py, stroma-07;
#                widgets = series/widgets.py on the server around series/widgets-browser.mjs here, with the local
#                headless Chromium, stroma-08; STROMA_WIDGETS_SHOTS=<dir> keeps its screenshots; sdk = series/sdk.py,
#                a third-party script and a capability written with @matrix-stroma/sdk, the CLI, stroma-09; import = series/import.py,
#                `stroma import` of an organisation made by Stroma's MAS account, oz-stroma-01: only on a bench whose conf
#                sets STROMA_SENDER_MAS=1 (oz-stroma.conf), where `all` includes it; mcp = series/mcp.py, a scripted MCP client
#                as Bob's agent Eve, OAuth through MAS, delegations, stroma-10; socle = series/socle.py, scope here,
#                members here, space.join, proposals, entries, kinds that stay put, oz-stroma-02; model = series/model.py,
#                the tests of the bench's model (bench/config/model.tests.yaml) played on the live daemon, Postgres and
#                OpenFGA, oz-stroma-03: only where that file exists, where `all` includes it)
#   --series discord  series/discord_real.py, DISCORD-REAL (stroma-20): a real Discord test bot in a real server; with
#                --deploy sends STROMA_BENCH_DISCORD_ENV (default ~/.config/stroma-test/discord.env: APP_ID, BOT_TOKEN,
#                GUILD_ID, CLIENT_SECRET optional; never committed) to the server, skipped without it, never in `all`
#   --series <name>  any other name: a developer's series brought by the overlay (series/<name>.py), e.g. Organyzm's caps
#   --overlay <dir>  (or STROMA_BENCH_OVERLAY) with --deploy: a developer's bench files laid over the deployed copy of
#                bench/ (e.g. config/model.yaml, config/model.tests.yaml, config/stroma.patch.toml): the bench then runs
#                that developer's model and configuration (bench/README.md, "A developer's model on the bench"); a site/
#                folder is that developer's web client, served at https://app.<domain>
# --deploy --reset together copy the tree, then erase the data and install once (a model of other roles or kinds
# needs an empty bench).
# Examples: bench/run.sh --deploy      bench/run.sh --series all      bench/run.sh --reset --no-series
#           bench/run.sh --conf bench/oz-stroma.conf --deploy
#           bench/run.sh --conf bench/oz-stroma.conf --overlay ../organyzm/stroma/bench --deploy --reset --series model
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
CONF=${STROMA_BENCH_CONF:-$ROOT/bench/bench.conf}
DEPLOY=0; RESET=0; SERIES=1; WHICH=bench; OWN=; OVERLAY=${STROMA_BENCH_OVERLAY:-}
while [ $# -gt 0 ]; do
  case "$1" in
    --conf) shift; CONF=${1:-} ;;
    --deploy) DEPLOY=1 ;; --reset) RESET=1 ;; --no-series) SERIES=0 ;;
    --overlay) shift; OVERLAY=${1:-} ;;
    --series) shift; WHICH=${1:-}; case "$WHICH" in bench|graph|authz|requests|approval|capabilities|widgets|sdk|mcp|import|socle|model|channels|discord|all) ;;
      *) [[ "$WHICH" =~ ^[a-z][a-z0-9_]{0,39}$ ]] && OWN=$WHICH \
           || { echo "--series bench|graph|authz|requests|approval|capabilities|widgets|sdk|mcp|import|socle|model|channels|discord|all|<a developer's series>" >&2; exit 2; } ;; esac ;;
    *) echo "usage: bench/run.sh [--conf <file>] [--overlay <dir>] [--deploy] [--reset] [--no-series] [--series bench|graph|authz|requests|approval|capabilities|widgets|sdk|mcp|import|socle|model|channels|discord|all|<a developer's series>]" >&2; exit 2 ;;
  esac
  shift
done
[ -f "$CONF" ] || { echo "bench conf not found: $CONF" >&2; exit 2; }
if [ -n "$OVERLAY" ]; then
  [ "$DEPLOY" = 1 ] || { echo "--overlay goes with --deploy (the overlay is laid over the deployed copy)" >&2; exit 2; }
  [ -d "$OVERLAY" ] || { echo "overlay not found: $OVERLAY" >&2; exit 2; }
  OVERLAY=$(cd "$OVERLAY" && pwd)
fi
CONF=$(cd "$(dirname "$CONF")" && pwd)/$(basename "$CONF")
set -a; . "$CONF"; set +a
for v in STROMA_BENCH_NAME STROMA_BENCH_DOMAIN STROMA_BENCH_HOME STROMA_BENCH_SSH STROMA_BENCH_LOCK; do
  [ -n "${!v:-}" ] || { echo "$CONF: $v missing" >&2; exit 2; }
done

# STROMA_BENCH_LOCKED holds the path of the lock the caller already holds (the nightly pass); "1" (older callers)
# stands for the Stroma bench's own lock only, never for another bench.
if [ "${STROMA_BENCH_LOCKED:-}" != "$STROMA_BENCH_LOCK" ] \
   && ! { [ "${STROMA_BENCH_LOCKED:-}" = 1 ] && [ "$CONF" = "$ROOT/bench/bench.conf" ]; }; then
  exec 9>>"$STROMA_BENCH_LOCK"
  if ! flock -n 9; then
    echo "bench lock held by: $(cat "$STROMA_BENCH_LOCK.owner" 2>/dev/null || echo unknown); waiting..." >&2
    flock -w "${STROMA_BENCH_LOCK_WAIT:-5400}" 9 || { echo "bench lock: gave up waiting" >&2; exit 75; }
  fi
  echo "$(date -u +%H:%M:%S) pid $$ $ROOT $STROMA_BENCH_NAME bench/run.sh $*" > "$STROMA_BENCH_LOCK.owner"
  export STROMA_BENCH_LOCKED=$STROMA_BENCH_LOCK
  trap ': > "$STROMA_BENCH_LOCK.owner"' EXIT
fi

SSH="ssh -o BatchMode=yes $STROMA_BENCH_SSH"
REMOTE=$STROMA_BENCH_HOME/src
if [ "$DEPLOY" = 1 ]; then
  SHA=$(git -C "$ROOT" rev-parse HEAD)
  git -C "$ROOT" diff --quiet HEAD -- bench deploy crates Cargo.toml Cargo.lock \
    || echo "deploy: uncommitted changes are NOT deployed (git archive HEAD = $SHA)" >&2
  echo "deploy $SHA to $STROMA_BENCH_SSH:$REMOTE ($STROMA_BENCH_NAME, $(basename "$CONF"))"
  # The server's scripts read bench/bench.conf next to them: the deployed copy gets this bench's conf under that name.
  CONF64=$(base64 -w0 < "$CONF")
  # A developer's overlay (committed files only when it is a git tree, like the copy itself), sent first, then laid
  # over bench/ of the new copy.
  OVERLAY_SRC=none
  $SSH "sudo bash -c 'mkdir -p $STROMA_BENCH_HOME; rm -f $STROMA_BENCH_HOME/overlay.tar'"
  if [ -n "$OVERLAY" ]; then
    if OTOP=$(git -C "$OVERLAY" rev-parse --show-toplevel 2>/dev/null); then
      OREL=$(git -C "$OVERLAY" rev-parse --show-prefix); OSHA=$(git -C "$OVERLAY" rev-parse HEAD)
      git -C "$OTOP" diff --quiet HEAD -- "$OREL" || echo "deploy: uncommitted changes of the overlay are NOT deployed" >&2
      git -C "$OTOP" archive --format=tar "HEAD:$OREL" | $SSH "sudo bash -c 'cat > $STROMA_BENCH_HOME/overlay.tar'"
      OVERLAY_SRC="$(basename "$OTOP") ${OREL:-./} $OSHA"
    else
      tar -C "$OVERLAY" -cf - . | $SSH "sudo bash -c 'cat > $STROMA_BENCH_HOME/overlay.tar'"
      OVERLAY_SRC="${STROMA_BENCH_OVERLAY_SOURCE:-$OVERLAY (not a git tree)}"
    fi
    echo "overlay: $OVERLAY_SRC"
  fi
  # DISCORD-REAL: the operator's file of a real Discord test bot goes to the server only for that series (never
  # committed; absent by default); any other deployment removes it, and the bench's bot leaves the gateway.
  DISCORD_ENV=${STROMA_BENCH_DISCORD_ENV:-$HOME/.config/stroma-test/discord.env}
  if [ "$WHICH" = discord ] && [ "$SERIES" = 1 ] && [ -s "$DISCORD_ENV" ]; then
    $SSH "sudo bash -c 'umask 077; cat > $STROMA_BENCH_HOME/discord.env'" < "$DISCORD_ENV"
    echo "discord: the test bot's file sent (DISCORD-REAL)"
  else
    $SSH "sudo rm -f $STROMA_BENCH_HOME/discord.env"
  fi
  STEP=install.sh; [ "$RESET" = 1 ] && STEP=reset.sh
  git -C "$ROOT" archive --format=tar HEAD | $SSH "sudo bash -c '
    set -e; H=$STROMA_BENCH_HOME; mkdir -p \$H; chmod 711 \$H; rm -rf \$H/src.new; mkdir -p \$H/src.new
    tar --no-same-owner -C \$H/src.new -xf -
    if [ -s \$H/overlay.tar ]; then tar --no-same-owner --no-overwrite-dir -C \$H/src.new/bench -xf \$H/overlay.tar; fi
    rm -f \$H/overlay.tar
    echo $SHA > \$H/src.new/.source-sha; echo \"$OVERLAY_SRC\" > \$H/src.new/.overlay-source
    echo $CONF64 | base64 -d > \$H/src.new/bench/bench.conf
    if [ -d \$H/src ]; then rm -rf \$H/src.old; mv \$H/src \$H/src.old; fi
    mv \$H/src.new \$H/src; bash \$H/src/bench/scripts/$STEP'"
  RESET=0
fi
if [ "$RESET" = 1 ]; then
  $SSH "sudo bash $REMOTE/bench/scripts/reset.sh"
fi
if [ "$SERIES" = 1 ]; then
  # The deployed copy must be this bench's (its conf names the same stack): a series never runs on another bench.
  $SSH "grep -qx 'STROMA_BENCH_NAME=$STROMA_BENCH_NAME' $REMOTE/bench/bench.conf" \
    || { echo "$STROMA_BENCH_SSH:$REMOTE is not $STROMA_BENCH_NAME (deploy it first: --deploy)" >&2; exit 1; }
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
  if [ "$WHICH" = sdk ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/sdk.py" || rc=1; fi
  if [ "$WHICH" = mcp ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/mcp.py" || rc=1; fi
  if [ "$WHICH" = socle ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/socle.py" || rc=1; fi
  if [ "$WHICH" = channels ] || [ "$WHICH" = all ]; then $SSH "sudo python3 $REMOTE/bench/series/channels.py" || rc=1; fi
  # DISCORD-REAL touches a real server: only when asked by name (never in all), skipped without the operator's file.
  if [ "$WHICH" = discord ]; then $SSH "sudo python3 $REMOTE/bench/series/discord_real.py" || rc=1; fi
  if [ "$WHICH" = import ] || { [ "$WHICH" = all ] && [ "${STROMA_SENDER_MAS:-}" = 1 ]; }; then
    $SSH "sudo python3 $REMOTE/bench/series/import.py" || rc=1
  fi
  if [ "$WHICH" = model ] || { [ "$WHICH" = all ] && $SSH "test -f $REMOTE/bench/config/model.tests.yaml"; }; then
    $SSH "sudo python3 $REMOTE/bench/series/model.py" || rc=1
  fi
  # A developer's own series (an overlay's series/<name>.py, next to the bench's: it may import bench, graph, authz…).
  if [ -n "$OWN" ]; then
    if $SSH "test -f $REMOTE/bench/series/$OWN.py"; then $SSH "sudo python3 $REMOTE/bench/series/$OWN.py" || rc=1
    else echo "no series $OWN on $STROMA_BENCH_NAME (an overlay brings series/$OWN.py: --deploy --overlay)" >&2; rc=2; fi
  fi
  exit $rc
fi
