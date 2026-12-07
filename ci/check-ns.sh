#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The event namespace is written once, in crates/stroma-graph/src/ns.rs (EVENT_NS).
set -euo pipefail
cd "$(dirname "$0")/.."
hits=$(grep -rnF "me.organyzm.stroma" crates --include='*.rs' | grep -v '^crates/stroma-graph/src/ns.rs:' || true)
if [ -n "$hits" ]; then
  echo "error: event namespace written outside stroma-graph/src/ns.rs (use EVENT_NS):"
  echo "$hits"
  exit 1
fi
echo "ok: event namespace only in ns.rs"
