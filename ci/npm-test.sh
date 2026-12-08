#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Runs `npm test` in every package of the repository (no package: nothing to do). The SDKs first: the examples use
# them through file: links (widgets/sdk <- sdk <- examples).
set -euo pipefail
cd "$(dirname "$0")/.."
found=0
while IFS= read -r pkg; do
  dir=$(dirname "$pkg")
  found=1
  echo "== npm test in $dir"
  if [ -f "$dir/package-lock.json" ]; then (cd "$dir" && npm ci --no-audit --no-fund); fi
  (cd "$dir" && npm test)
done < <(find . -name package.json -not -path '*/node_modules/*' -not -path './target/*' \
  | awk '{ o = ($0 ~ /^\.\/widgets\/sdk\//) ? 0 : ($0 ~ /^\.\/sdk\//) ? 1 : 2; print o "\t" $0 }' | sort | cut -f2-)
[ "$found" = 1 ] || echo "no package.json: nothing to test"
