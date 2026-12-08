#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Publishes @matrix-stroma/widget-sdk, then @matrix-stroma/sdk, on npm (or checks both with --dry-run).
# In the repository the SDK depends on the widget SDK by path (file:../widgets/sdk), so that tests always run the code
# next to it; the published SDK depends on the published widget SDK of the same version. This script tests and builds
# the SDK, copies the files it declares outside the repository (npm would apply the repository's .gitignore, which
# ignores sdk/dist), and publishes that copy with the dependency rewritten. npm's credentials come from npm's own
# configuration (NPM_CONFIG_USERCONFIG, or NODE_AUTH_TOKEN with setup-node in a CI); nothing here reads a token.
#   bash ci/npm-publish.sh --dry-run     what would be published (files, size), nothing sent
#   bash ci/npm-publish.sh               publish (access public, from publishConfig)
set -euo pipefail
cd "$(dirname "$0")/.."
DRY=(); [ "${1:-}" = --dry-run ] && DRY=(--dry-run)
STAGE=$(mktemp -d); trap 'rm -rf "$STAGE"' EXIT

(cd widgets/sdk && npm test)
(cd sdk && npm ci --no-audit --no-fund && npm test && npm run build)

WV=$(node -p 'require("./widgets/sdk/package.json").version')
SV=$(node -p 'require("./sdk/package.json").version')
[ "$WV" = "$SV" ] || { echo "versions differ: widget-sdk $WV, sdk $SV" >&2; exit 1; }

mkdir "$STAGE/package"
cp sdk/package.json "$STAGE/package/"
for f in $(node -p 'require("./sdk/package.json").files.join(" ")'); do cp -R "sdk/$f" "$STAGE/package/"; done
node -e '
  const fs = require("fs"), p = process.argv[1] + "/package/package.json", v = process.argv[2];
  const j = JSON.parse(fs.readFileSync(p, "utf8"));
  j.dependencies["@matrix-stroma/widget-sdk"] = "^" + v;
  fs.writeFileSync(p, JSON.stringify(j, null, 2) + "\n");
' "$STAGE" "$WV"
# Only the declared files: no tests; the types must be there.
if find "$STAGE/package" -path '*/test/*' | grep -q .; then echo "tests in the package" >&2; exit 1; fi
[ -f "$STAGE/package/dist/index.d.ts" ] || { echo "types missing (dist/index.d.ts)" >&2; exit 1; }

npm publish "${DRY[@]}" ./widgets/sdk
npm publish "${DRY[@]}" "$STAGE/package"
