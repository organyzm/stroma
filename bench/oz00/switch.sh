#!/bin/bash
# oz-stroma-00 (throwaway): change the deployed Organyzm-on-Stroma bench in place, on the server (root).
#   switch.sh organyzm   Stroma runs as @organyzm (namespace @organyzm, @organyzm_*, device @organyzm_device)
#   switch.sh tofu|verified   [requests] identity
# Undone by bench/run.sh --conf bench/oz-stroma.conf --reset (install.sh renders the files again from the deployed copy).
set -euo pipefail
. /opt/oz-stroma-bench/src/bench/scripts/common.sh
load_secrets
T=$RUN/stroma/stroma.toml
ready() { for _ in $(seq 90); do curl -fsS -o /dev/null "$1" 2>/dev/null && return 0; sleep 2; done; echo "not ready: $1" >&2; return 1; }
case "$1" in
  organyzm)
    sed -i 's/^sender_localpart = "stroma"$/sender_localpart = "organyzm"/; s/^user_prefix = "stroma_"$/user_prefix = "organyzm_"/' "$T"
    grep -q '^device_localpart' "$T" || sed -i '/^\[requests\]$/a device_localpart = "organyzm_device"' "$T"
    docker run --rm --entrypoint stroma -e STROMA_AS_TOKEN -e STROMA_HS_TOKEN "$IMAGE" register \
      --server-name "$STROMA_BENCH_DOMAIN" --url "http://$STROMA_BENCH_NAME-stroma:8009" \
      --sender-localpart organyzm --user-prefix organyzm_ > "$RUN/synapse/stroma-registration.yaml.tmp"
    chown 0:991 "$RUN/synapse/stroma-registration.yaml.tmp"; chmod 640 "$RUN/synapse/stroma-registration.yaml.tmp"
    mv -f "$RUN/synapse/stroma-registration.yaml.tmp" "$RUN/synapse/stroma-registration.yaml"
    dc stop stroma >/dev/null
    dc restart synapse >/dev/null
    ready "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/versions"
    curl -sS -X POST -H "Authorization: Bearer $STROMA_AS_TOKEN" -H 'Content-Type: application/json' \
      -d '{"type":"m.login.application_service","username":"organyzm","inhibit_login":true}' \
      "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/v3/register"; echo
    echo "registration:"; grep -E 'sender_localpart|regex' "$RUN/synapse/stroma-registration.yaml"
    echo "stroma.toml:"; grep -E '^(sender_localpart|user_prefix|device_localpart|identity)' "$T"
    echo "stroma stopped (start: switch.sh start)"
    ;;
  core)
    # Like production: the sender is an existing MAS account (@oz00core, created first, rooms made with its own token).
    U=oz00core
    sed -i "s/^sender_localpart = \".*\"$/sender_localpart = \"$U\"/; s/^user_prefix = \".*\"$/user_prefix = \"${U}_\"/; s/^device_localpart = \".*\"$/device_localpart = \"${U}_device\"/" "$T"
    docker run --rm --entrypoint stroma -e STROMA_AS_TOKEN -e STROMA_HS_TOKEN "$IMAGE" register \
      --server-name "$STROMA_BENCH_DOMAIN" --url "http://$STROMA_BENCH_NAME-stroma:8009" \
      --sender-localpart $U --user-prefix ${U}_ > "$RUN/synapse/stroma-registration.yaml.tmp"
    chown 0:991 "$RUN/synapse/stroma-registration.yaml.tmp"; chmod 640 "$RUN/synapse/stroma-registration.yaml.tmp"
    mv -f "$RUN/synapse/stroma-registration.yaml.tmp" "$RUN/synapse/stroma-registration.yaml"
    dc stop stroma >/dev/null; find "$H/data/stroma" -mindepth 1 -delete
    dc restart synapse >/dev/null
    ready "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/versions"
    grep -E 'sender_localpart|regex' "$RUN/synapse/stroma-registration.yaml"; grep -E '^(sender_localpart|user_prefix|device_localpart|identity)' "$T"
    dc start stroma >/dev/null; ready "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"; echo started
    ;;
  start)
    dc start stroma >/dev/null; ready "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"
    curl -fsS "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/healthz"; echo
    ;;
  stop) dc stop stroma >/dev/null; echo stopped ;;
  wipe-device)
    # The crypto store belongs to the former device user (@stroma_device): a new device localpart needs a new store.
    dc stop stroma >/dev/null; find "$H/data/stroma" -mindepth 1 -delete; echo "device store erased"
    dc start stroma >/dev/null; ready "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"; echo started
    ;;
  tofu|verified)
    sed -i "s/^identity = \".*\"$/identity = \"$1\"/" "$T"
    dc restart stroma >/dev/null; ready "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"
    grep -E '^identity' "$T"
    ;;
  *) echo "usage: switch.sh organyzm|start|stop|tofu|verified" >&2; exit 2 ;;
esac
