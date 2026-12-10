#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# The demo accounts of the site's screenshots (Acme Studio, README Quickstart), on the Stroma test bench only:
# lea (Lea), tom (Tom), dupont (Ms Dupont), claude (Claude, an agent). Created in the bench's MAS once, password set
# again on every run. Passwords are generated here into a private file of the operations machine (never committed);
# the verification page's code is read from the bench's secrets into the same file.
# Usage (operations machine, bench lock held by the caller): site/captures/accounts.sh <secrets.json>
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${1:?secrets.json}
set -a; . "$ROOT/bench/bench.conf"; set +a
umask 077
if [ ! -s "$OUT" ]; then
  python3 - "$OUT" <<'PY'
import json, secrets, sys
json.dump({u: secrets.token_urlsafe(18) for u in ("lea", "tom", "dupont", "claude")}, open(sys.argv[1], "w"))
PY
fi
# On the server: register each account (or set its password again), then print the verification code.
CODE=$(python3 - "$OUT" <<'PY' | ssh -o BatchMode=yes "$STROMA_BENCH_SSH" "sudo bash -s" | sed -n 's/^VERIFY_CODE=//p'
import json, shlex, sys
pw = json.load(open(sys.argv[1]))
names = {"lea": "Lea", "tom": "Tom", "dupont": "Ms Dupont", "claude": "Claude (agent)"}
print(". /opt/stroma-bench/src/bench/scripts/common.sh")
for u, name in names.items():
    p = shlex.quote(pw[u])
    print("dc exec -T mas mas-cli manage register-user -c /config/config.yaml --yes --ignore-password-complexity "
          "--password %s --display-name %s %s </dev/null >/dev/null 2>&1 || dc exec -T mas mas-cli manage set-password "
          "-c /config/config.yaml --ignore-complexity %s %s </dev/null >/dev/null" % (p, shlex.quote(name), u, u, p))
print("load_secrets; echo VERIFY_CODE=$STROMA_VERIFY_CODE")
PY
)
[ -n "$CODE" ] || { echo "accounts: no verification code from the bench" >&2; exit 1; }
CODE=$CODE python3 - "$OUT" <<'PY'
import json, os, sys
d = json.load(open(sys.argv[1])); d["verify_code"] = os.environ["CODE"]; json.dump(d, open(sys.argv[1], "w"))
PY
echo "demo accounts ready: lea tom dupont claude (passwords in $OUT)"
