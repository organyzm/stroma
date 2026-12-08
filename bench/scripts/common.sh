# SPDX-License-Identifier: AGPL-3.0-or-later
# Shared by the bench scripts that run on the server (as root): places, secrets, docker compose.
SRC=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
B=$SRC/bench
set -a; . "$B/bench.conf"; set +a
# Stroma's account (sender_localpart): @stroma unless the conf says otherwise (oz-stroma.conf: @organyzm, a MAS account).
export STROMA_SENDER=${STROMA_SENDER:-stroma}
H=$STROMA_BENCH_HOME
RUN=$H/run
SEC=$H/secrets
SECRETS=$SEC/bench.env
IMAGE=stroma-daemon:$STROMA_BENCH_NAME
ACCOUNTS="alice:Alice:owner bob:Bob:member carla:Carla:guest dan:Dan:none eve:Eve:agent"
dc() { docker compose --project-directory "$B" -f "$B/compose.yaml" --env-file "$B/bench.conf" "$@"; }
load_secrets() { set -a; . "$SECRETS"; set +a; }
