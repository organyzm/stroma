#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The Stroma bench's nightly pass: every series, one by one, on main, each evening at 22:00 Europe/Paris (systemd user
# timer stroma-bench-night, operations machine), ONLY when main changed since the last green pass. Runs in its own
# worktree (STROMA_NIGHT_TREE, default ~/stroma-wt/bench-night, detached), never in the main checkout. Holds this bench's
# lock for the whole pass (waits up to 4 h for a work item's run to end). Writes <state>/bench-night.json:
#   {"date", "sha", "ok", "failed": [...], "minutes", "log", "green_sha"}   (read by the alert of a red night)
# and, when main did not change, one line in <state>/bench-night-skips.log (no JSON written: nothing to announce).
#   STROMA_REPO         the checkout whose refs are read (default ~/stroma)
#   STROMA_NIGHT_REF    what "main" is (default main; the operations machine fetches and passes origin/main)
#   STROMA_NIGHT_STATE  state folder (default ~/.local/state/stroma)
#   STROMA_NIGHT_FORCE  1: run even when main is the last green sha
#   STROMA_NIGHT_SERIES a partial pass: these series only (names of bench/run.sh --series, space-separated); it never
#                       sets green_sha
# Series: those of bench/run.sh --series, one by one, but only where they apply, as bench/run.sh --series all knows:
# IMPORT only on a bench whose Stroma account is a MAS account (STROMA_SENDER_MAS=1, bench/oz-stroma.conf: here it
# cannot pass, X1); MODEL only where bench/config/model.tests.yaml exists (a developer's overlay lays it; the nightly
# pass deploys none: Organyzm's nightly pass plays it with Organyzm's model). A series left out is never silent: a line
# "== series <name>: not run (<why>)" in the log and "not_run": {"<NAME>": "<why>"} in bench-night.json.
set -uo pipefail
REPO=${STROMA_REPO:-$HOME/stroma}
WT=${STROMA_NIGHT_TREE:-$HOME/stroma-wt/bench-night}
REF=${STROMA_NIGHT_REF:-main}
STATE=${STROMA_NIGHT_STATE:-$HOME/.local/state/stroma}; mkdir -p "$STATE"
JSON=$STATE/bench-night.json
day=$(TZ=Europe/Paris date +%F); log=$STATE/bench-night-$day.log; start=$(date +%s)
want=$(git -C "$REPO" rev-parse --short "$REF") || { echo "night: no $REF in $REPO" >&2; exit 2; }
green=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("green_sha",""))' "$JSON" 2>/dev/null || true)
if [ -n "$green" ] && [ "$want" = "$green" ] && [ "${STROMA_NIGHT_FORCE:-0}" != 1 ]; then
  echo "$(date -u +%FT%TZ) main $want unchanged since the last green pass: nothing run" | tee -a "$STATE/bench-night-skips.log"
  exit 0
fi
[ -d "$WT" ] || git -C "$REPO" worktree add -q --detach "$WT" "$REF"
git -C "$WT" reset -q --hard && git -C "$WT" clean -qfd -e node_modules
git -C "$WT" checkout -q --force --detach "$want" && git -C "$WT" reset -q --hard "$want"
sha=$(git -C "$WT" rev-parse --short HEAD)
set -a; . "$WT/bench/bench.conf"; set +a
: > "$log"
exec 9>>"$STROMA_BENCH_LOCK"
if ! flock -n 9; then
  echo "lock held by: $(cat "$STROMA_BENCH_LOCK.owner" 2>/dev/null)" >> "$log"
  flock -w 14400 9 || { echo "lock: gave up after 4 h" >> "$log"; rc=75; }
fi
failed="" not_run=""
if [ "${rc:-0}" != 75 ]; then
  echo "$(date -u +%H:%M:%S) pid $$ stroma bench-night $sha" > "$STROMA_BENCH_LOCK.owner"
  export STROMA_BENCH_LOCKED=$STROMA_BENCH_LOCK
  cd "$WT"
  series=$(sed -n 's/.*case "\$WHICH" in \([a-z|]*\)) ;;.*/\1/p' bench/run.sh | head -1 | tr '|' '\n' | grep -vx all)
  if [ -n "${STROMA_NIGHT_SERIES:-}" ]; then series=$(echo "$series" | grep -xF -f <(tr ' ' '\n' <<< "$STROMA_NIGHT_SERIES")); fi
  declare -A why=()
  [ "${STROMA_SENDER_MAS:-}" = 1 ] || why[import]="this bench's Stroma account is not a MAS account (STROMA_SENDER_MAS); played by Organyzm's nightly pass"
  [ -f bench/config/model.tests.yaml ] || why[model]="no bench/config/model.tests.yaml without a developer's overlay; played by Organyzm's nightly pass with its model"
  { echo "== deploy + reset ($sha)"; bench/run.sh --deploy --reset --no-series; } >> "$log" 2>&1
  rc=$?
  if [ $rc != 0 ]; then failed="DEPLOY"
  else
    for s in $series; do
      if [ -n "${why[$s]:-}" ]; then
        echo "== series $s: not run (${why[$s]})" >> "$log"; not_run="$not_run${s^^}=${why[$s]}"$'\n'; continue
      fi
      echo "== series $s" >> "$log"
      bench/run.sh --series "$s" >> "$log" 2>&1 || { failed="$failed ${s^^}"; rc=1; }
    done
  fi
  : > "$STROMA_BENCH_LOCK.owner"
else failed="LOCK"
fi
python3 - "$JSON" "$day" "$sha" "$rc" "$failed" "$(( ($(date +%s) - start) / 60 ))" "$log" "$green" "$not_run" "${STROMA_NIGHT_SERIES:-}" <<'EOF'
import json, sys
path, day, sha, rc, failed, minutes, log, green, not_run, partial = sys.argv[1:]
ok = rc == "0"
json.dump({"date": day, "sha": sha, "ok": ok, "failed": failed.split(), "minutes": int(minutes), "log": log,
           "not_run": dict(l.split("=", 1) for l in not_run.splitlines() if "=" in l),
           "series": partial or "all", "green_sha": sha if ok and not partial else green}, open(path, "w"), indent=1)
EOF
find "$STATE" -name 'bench-night-2*.log' -mtime +14 -delete
exit $rc
