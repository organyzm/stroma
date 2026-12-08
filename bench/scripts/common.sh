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
# A developer's overlay may bring services of its own (compose.overlay.yaml: its capabilities, the fakes they talk to).
dc() {
  local files=(-f "$B/compose.yaml")
  [ -f "$B/compose.overlay.yaml" ] && files+=(-f "$B/compose.overlay.yaml")
  docker compose --project-directory "$B" "${files[@]}" --env-file "$B/bench.conf" "$@"
}
# The services of the overlay's compose file only (restarted with the bench's own after a deployment).
overlay_services() {
  [ -f "$B/compose.overlay.yaml" ] || return 0
  comm -13 <(docker compose --project-directory "$B" -f "$B/compose.yaml" --env-file "$B/bench.conf" config --services | sort) \
           <(dc config --services | sort)
}
load_secrets() { set -a; . "$SECRETS"; set +a; }
