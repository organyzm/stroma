#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Install or update the Stroma test bench on the server (root). Idempotent: keeps secrets, data and accounts.
# Called by bench/deploy.sh after copying the repository to ${STROMA_BENCH_HOME}/src, and by reset.sh.
# Steps: secrets, keys, configuration files, image of the daemon (deploy/Dockerfile, built here), registration
# file (`stroma register`), the stack, the OpenFGA store, the test accounts and their credentials file (root only).
set -euo pipefail
. "$(dirname "$0")/common.sh"
umask 077
mkdir -p "$RUN"/synapse "$RUN"/mas "$RUN"/element "$RUN"/site "$RUN"/stroma "$H"/data/postgres "$H"/data/synapse "$H"/state
# Crypto store of Stroma's device (stroma-requests), written by the daemon (uid 10001).
install -d -m 700 -o 10001 -g 10001 "$H/data/stroma"
install -d -m 700 "$SEC"
chmod 711 "$H" "$RUN"
# postgres:alpine runs as uid 70
chown 70:70 "$H/data/postgres"; chmod 700 "$H/data/postgres"

touch "$SECRETS"; chmod 600 "$SECRETS"
gen() { grep -q "^$1=." "$SECRETS" || { sed -i "/^$1=/d" "$SECRETS"; echo "$1=$2" >> "$SECRETS"; }; }
gen POSTGRES_PASSWORD "$(openssl rand -hex 24)"
gen SYNAPSE_MACAROON_SECRET "$(openssl rand -hex 32)"
gen SYNAPSE_FORM_SECRET "$(openssl rand -hex 32)"
gen MAS_SYNAPSE_SECRET "$(openssl rand -hex 32)"
gen MAS_ENCRYPTION_SECRET "$(openssl rand -hex 32)"
gen OPENFGA_KEY "$(openssl rand -hex 32)"
gen STROMA_AS_TOKEN "$(openssl rand -hex 32)"
gen STROMA_HS_TOKEN "$(openssl rand -hex 32)"
# stroma-requests: sign-in code of the verification page, passphrase of the device's crypto store.
gen STROMA_VERIFY_CODE "$(openssl rand -base64 24 | tr -dc 'A-Za-z0-9' | cut -c1-20)"
gen STROMA_REQUESTS_PASSPHRASE "$(openssl rand -hex 32)"
# stroma-capabilities: the key sealing accounts, the signing secrets shared with each capability, the fake OAuth client.
gen STROMA_CAPABILITIES_KEY "$(openssl rand -hex 32)"
gen CAPABILITY_MAIL_SIGNING "$(openssl rand -hex 32)"
gen CAPABILITY_ECHO_SIGNING "$(openssl rand -hex 32)"
gen CAPABILITY_ECHO_OAUTH "$(openssl rand -hex 24)"
# stroma-09: the tickets capability, written with @matrix-stroma/sdk.
gen CAPABILITY_TICKETS_SIGNING "$(openssl rand -hex 32)"
# oz-stroma-01: the password of Stroma's account when it is a MAS account (STROMA_SENDER_MAS=1, oz-stroma.conf).
gen PASSWORD_CORE "$(openssl rand -base64 24 | tr -dc 'A-Za-z0-9' | cut -c1-20)"
# stroma-10: Stroma's client at MAS (MCP sign-in of local accounts).
gen STROMA_MCP_MAS_SECRET "$(openssl rand -hex 32)"
# stroma-13: the seed of Stroma's transfer key (Ed25519: signs its packages and receipts).
gen STROMA_TRANSFER_KEY "$(openssl rand -hex 32)"
# The routes of the fake channels (stroma-20, CHANNELS series): only the series drives them.
gen STROMA_CHANNELS_FAKE_TOKEN "$(openssl rand -hex 24)"
for a in $ACCOUNTS; do
  u=${a%%:*}; gen "PASSWORD_${u^^}" "$(openssl rand -base64 24 | tr -dc 'A-Za-z0-9' | cut -c1-20)"
done
load_secrets

[ -s "$RUN/synapse/signing.key" ] || echo "ed25519 a_$(openssl rand -hex 2) $(openssl rand 32 | base64 | tr -d '=\n')" > "$RUN/synapse/signing.key"
[ -s "$RUN/mas/signing.key" ] || openssl genrsa -out "$RUN/mas/signing.key" 2048 2>/dev/null

# Federation (stroma-13): off unless the conf names peers (STROMA_FEDERATION_PEERS, space-separated server names).
if [ -n "${STROMA_FEDERATION_PEERS:-}" ]; then
  export SYNAPSE_LISTENER_RESOURCES="client, openid, federation" SYNAPSE_SERVE_WELLKNOWN=true
  export SYNAPSE_FEDERATION_WHITELIST="[$(printf '"%s", ' "$STROMA_BENCH_DOMAIN" $STROMA_FEDERATION_PEERS | sed 's/, $//')]"
else
  export SYNAPSE_LISTENER_RESOURCES="client, openid" SYNAPSE_SERVE_WELLKNOWN=false SYNAPSE_FEDERATION_WHITELIST="[]"
fi
R="python3 $B/scripts/render.py"
$R "$B/config/synapse.yaml.in" "$RUN/synapse/homeserver.yaml" 640 0 991
install -m 640 -o 0 -g 991 "$B/config/synapse-log.yaml" "$RUN/synapse/log.yaml"
chown 0:991 "$RUN/synapse" "$RUN/synapse/signing.key"; chmod 750 "$RUN/synapse"; chmod 640 "$RUN/synapse/signing.key"
install -d -m 750 -o 991 -g 991 "$H/data/synapse"
$R "$B/config/mas.yaml.in" "$RUN/mas/config.yaml" 640 0 65532
chown 0:65532 "$RUN/mas" "$RUN/mas/signing.key"; chmod 750 "$RUN/mas"; chmod 640 "$RUN/mas/signing.key"
$R "$B/config/element.json.in" "$RUN/element/config.json" 644 0 0
chmod 755 "$RUN/element"
# A developer's web client (overlay site/, served at https://app.<domain>): its files copied as they are, a
# config.json.in rendered like the templates (${STROMA_BENCH_DOMAIN}...); without one, a page saying so. Copied into
# the same folder (the container keeps its mount).
find "$RUN/site" -mindepth 1 -delete
if [ -d "$B/site" ]; then
  cp -a "$B/site/." "$RUN/site/"
  if [ -f "$RUN/site/config.json.in" ]; then $R "$RUN/site/config.json.in" "$RUN/site/config.json" 644 0 0; rm -f "$RUN/site/config.json.in"; fi
else
  echo '<!doctype html><meta charset="utf-8"><title>bench</title><p>No developer site on this bench (bench/run.sh --overlay with a site/ folder).' > "$RUN/site/index.html"
fi
chmod -R a+rX "$RUN/site"; chmod 755 "$RUN/site"
printf 'POSTGRES_PASSWORD=%s\n' "$POSTGRES_PASSWORD" > "$RUN/postgres.env"
cat > "$RUN/openfga.env" <<EOF
OPENFGA_DATASTORE_ENGINE=postgres
OPENFGA_DATASTORE_URI=postgres://bench:$POSTGRES_PASSWORD@postgres:5432/openfga?sslmode=disable
OPENFGA_AUTHN_METHOD=preshared
OPENFGA_AUTHN_PRESHARED_KEYS=$OPENFGA_KEY
EOF
chmod 600 "$RUN/postgres.env" "$RUN/openfga.env"

# Secret files of the daemon (it runs as 10001, see deploy/Dockerfile).
install -d -m 750 -o 0 -g 10001 "$RUN/stroma"
secret_file() { ( umask 027; printf '%s' "$2" > "$RUN/stroma/$1" ); chown 0:10001 "$RUN/stroma/$1"; chmod 640 "$RUN/stroma/$1"; }
secret_file as_token "$STROMA_AS_TOKEN"
secret_file hs_token "$STROMA_HS_TOKEN"
secret_file database_url "postgres://bench:$POSTGRES_PASSWORD@postgres:5432/stroma"
secret_file openfga_token "$OPENFGA_KEY"
secret_file verify_code "$STROMA_VERIFY_CODE"
secret_file requests_passphrase "$STROMA_REQUESTS_PASSPHRASE"
secret_file capabilities_key "$STROMA_CAPABILITIES_KEY"
secret_file capability_mail_signing "$CAPABILITY_MAIL_SIGNING"
secret_file capability_echo_signing "$CAPABILITY_ECHO_SIGNING"
secret_file capability_echo_oauth "$CAPABILITY_ECHO_OAUTH"
secret_file capability_tickets_signing "$CAPABILITY_TICKETS_SIGNING"
secret_file mcp_mas_secret "$STROMA_MCP_MAS_SECRET"
secret_file transfer_key "$STROMA_TRANSFER_KEY"
secret_file channels_fake_token "$STROMA_CHANNELS_FAKE_TOKEN"
# The capabilities' own copies (their containers run as root, read-only mounts).
install -d -m 700 "$RUN/capabilities" "$RUN/capabilities/mail" "$RUN/capabilities/echo" "$RUN/capabilities/tickets" \
  "$H/data/capability-send-email" "$H/data/capability-tickets"
( umask 077; printf '%s' "$CAPABILITY_MAIL_SIGNING" > "$RUN/capabilities/mail/signing_secret"
  printf '%s' "$CAPABILITY_ECHO_SIGNING" > "$RUN/capabilities/echo/signing_secret"
  printf '%s' "$CAPABILITY_ECHO_OAUTH" > "$RUN/capabilities/echo/oauth_client_secret"
  printf '%s' "$CAPABILITY_TICKETS_SIGNING" > "$RUN/capabilities/tickets/signing_secret" )
# @matrix-stroma/sdk from the copied sources (stroma-09): what npm would link, as relative links that hold inside the containers
# (/src): the SDK's widget SDK, the tickets capability's and the SDK series' @matrix-stroma/sdk.
link_pkg() { mkdir -p "$1/node_modules/@matrix-stroma"; ln -sfn "$2" "$1/node_modules/@matrix-stroma/$3"; }
link_pkg "$SRC/sdk" ../../../widgets/sdk widget-sdk
link_pkg "$SRC/examples/capabilities/tickets" ../../../../../sdk sdk
link_pkg "$SRC/bench/series" ../../../../sdk sdk

# The daemon's image, built here from the copied repository (never on a developer machine).
SHA=$(cat "$SRC/.source-sha" 2>/dev/null || echo unknown)
# A bench that shares another's image (STROMA_BENCH_IMAGE_FROM, stroma2.conf: the second server of the TRANSFER series)
# takes it when it was built from the same source: one Rust build for both.
FROM_IMAGE=stroma-daemon:${STROMA_BENCH_IMAGE_FROM:-}
if [ -n "${STROMA_BENCH_IMAGE_FROM:-}" ] && [ "$SHA" != unknown ]    && [ "$(docker image inspect "$FROM_IMAGE" --format '{{index .Config.Labels "stroma.source"}}' 2>/dev/null)" = "$SHA" ]; then
  docker tag "$FROM_IMAGE" "$IMAGE"
fi
if [ "$(docker image inspect "$IMAGE" --format '{{index .Config.Labels "stroma.source"}}' 2>/dev/null)" != "$SHA" ] || [ "$SHA" = unknown ]; then
  echo "building $IMAGE from $SHA"
  # One image build at a time on the server (each bench builds its own image; two Rust builds at once would not fit in
  # its memory): the second waits for the first.
  flock -w 7200 /tmp/stroma-image-build.lock docker build -q -f "$SRC/deploy/Dockerfile" --build-arg CARGO_BUILD_JOBS=2 --label "stroma.source=$SHA" -t "$IMAGE" "$SRC" >/dev/null
fi

# The registration file, written by `stroma register` from the image itself, for Stroma's account (STROMA_SENDER).
register() {
  docker run --rm --entrypoint stroma -e STROMA_AS_TOKEN -e STROMA_HS_TOKEN "$IMAGE" register \
    --server-name "$STROMA_BENCH_DOMAIN" --url "http://$STROMA_BENCH_NAME-stroma:8009" \
    --sender-localpart "$1" --user-prefix "${1}_" > "$RUN/synapse/stroma-registration.yaml.tmp"
  chown 0:991 "$RUN/synapse/stroma-registration.yaml.tmp"; chmod 640 "$RUN/synapse/stroma-registration.yaml.tmp"
  mv -f "$RUN/synapse/stroma-registration.yaml.tmp" "$RUN/synapse/stroma-registration.yaml"
}
# A core MAS account (STROMA_SENDER_MAS=1, as Organyzm's @organyzm in production) must exist in MAS before the
# registration claims its name: the first install (and the first after a reset) registers a namespace that leaves it
# free, creates the account further down, then writes the real registration.
CORE_BOOTSTRAP=0
if [ "${STROMA_SENDER_MAS:-}" = 1 ] && [ ! -f "$H/state/core-account" ]; then
  CORE_BOOTSTRAP=1; register "${STROMA_SENDER}-bootstrap"
else
  register "$STROMA_SENDER"
fi

# OpenFGA first: the daemon's configuration names its store.
dc up -d --remove-orphans postgres openfga
FGA=http://127.0.0.1:$STROMA_OPENFGA_LOCAL_PORT
for _ in $(seq 60); do curl -fsS "$FGA/healthz" >/dev/null 2>&1 && break; sleep 2; done
OPENFGA_STORE_ID=$(python3 - "$FGA" "$OPENFGA_KEY" "$STROMA_BENCH_NAME" <<'EOF'
import json, sys, urllib.request
url, key, name = sys.argv[1:4]
def call(method, path, body=None):
    req = urllib.request.Request(url + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                 headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(req, timeout=10))
stores = [s for s in call("GET", "/stores?page_size=100").get("stores", []) if s["name"] == name]
print(stores[0]["id"] if stores else call("POST", "/stores", {"name": name})["id"])
EOF
)
export OPENFGA_STORE_ID
$R "$B/config/stroma.toml.in" "$RUN/stroma/stroma.toml" 640 0 10001
# A developer's overlay (bench/run.sh --overlay) may change some settings of the daemon: config/stroma.patch.toml,
# rendered like the template, then laid over it table by table (scripts/toml_patch.py).
if [ -f "$B/config/stroma.patch.toml" ]; then
  $R "$B/config/stroma.patch.toml" "$RUN/stroma/stroma.patch.toml" 600 0 0
  python3 "$B/scripts/toml_patch.py" "$RUN/stroma/stroma.toml" "$RUN/stroma/stroma.patch.toml"
  rm -f "$RUN/stroma/stroma.patch.toml"
fi
# DISCORD-REAL (stroma-20): a real Discord bot in a real test server, only while the operator's file is here
# (<home>/discord.env: APP_ID, BOT_TOKEN, GUILD_ID, CLIENT_SECRET optional), sent by bench/run.sh --deploy --series discord
# from STROMA_BENCH_DISCORD_ENV and removed by any other deployment. Its account is confined to the category
# "stroma-test" of that server (a shared one), declares its commands there only, and the server is an operator's host.
rm -f "$RUN/stroma/discord_bot_token" "$RUN/stroma/discord_client_secret"
if [ -s "$H/discord.env" ]; then
  denv() { sed -n "s/^$1=//p" "$H/discord.env" | head -1 | tr -d '\r\n "'"'"; }
  DAPP=$(denv APP_ID | tr -dc '0-9'); DGUILD=$(denv GUILD_ID | tr -dc '0-9')
  secret_file discord_bot_token "$(denv BOT_TOKEN)"
  DSECRET=; if [ -n "$(denv CLIENT_SECRET)" ]; then secret_file discord_client_secret "$(denv CLIENT_SECRET)"
    DSECRET='client_secret_file = "/config/discord_client_secret"'; fi
  cat >> "$RUN/stroma/stroma.toml" <<EOF

# DISCORD-REAL (written by scripts/install.sh from <home>/discord.env)
[[channels.accounts]]
id = "discord"
adapter = "discord"
name = "Discord"
app_id = "$DAPP"
bot_token_file = "/config/discord_bot_token"
$DSECRET
hosts = ["$DGUILD"]
category = "stroma-test"
slash_commands = "guilds"
test_person_prefix = "[stroma-test] "
EOF
  echo "DISCORD-REAL: the test bot's account is configured (confined to the category stroma-test)"
fi
# The bench's model and test flow (APPROVAL series); an overlay's config/model.yaml takes its place.
install -m 640 -o 0 -g 10001 "$B/config/model.yaml" "$RUN/stroma/model.yaml"
install -m 640 -o 0 -g 10001 "$B/config/flow-decides.yaml" "$RUN/stroma/flow-decides.yaml"
# The manifests of the capabilities (CAPABILITIES series).
install -d -m 750 -o 0 -g 10001 "$RUN/stroma/capabilities"
install -m 640 -o 0 -g 10001 "$SRC/examples/capabilities/send-email/capability.toml" "$RUN/stroma/capabilities/mail.toml"
install -m 640 -o 0 -g 10001 "$B/capabilities/echo/capability.toml" "$RUN/stroma/capabilities/echo.toml"
install -m 640 -o 0 -g 10001 "$SRC/examples/capabilities/tickets/capability.toml" "$RUN/stroma/capabilities/tickets.toml"
# A developer's capabilities (overlay: config/capabilities.toml, their services in compose.overlay.yaml): signing
# secrets, manifests and [[capabilities.services]] entries; one of the bench's with the same name gives way.
if [ -f "$B/config/capabilities.toml" ]; then
  $R "$B/config/capabilities.toml" "$RUN/capabilities.overlay.toml" 600 0 0
  echo "overlay capabilities: $(python3 "$B/scripts/overlay_capabilities.py" "$RUN/capabilities.overlay.toml" "$B" "$RUN" \
    "$SECRETS" "$RUN/stroma/stroma.toml" | tr '\n' ' ')"
  rm -f "$RUN/capabilities.overlay.toml"
  load_secrets
fi
# A developer's hook before the stack starts (overlay: hooks/before-up.sh, sourced: data directories of its services).
if [ -f "$B/hooks/before-up.sh" ]; then . "$B/hooks/before-up.sh"; fi

dc up -d --remove-orphans
# A changed configuration needs a restart (up -d only recreates changed services; files are replaced, not edited).
# The overlay's services too: they mount the copied tree, replaced by a deployment.
dc restart synapse mas element site stroma capability-send-email capability-echo capability-tickets fake-signal-cli $(overlay_services) >/dev/null

# Ready: through Traefik, as a client would see it.
wait_url() { for _ in $(seq 90); do curl -fsS -o /dev/null "$1" 2>/dev/null && return 0; sleep 2; done; echo "not ready: $1" >&2; return 1; }
wait_url "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/versions"
wait_url "https://auth.$STROMA_BENCH_DOMAIN/health"
wait_url "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"
wait_url "https://stroma.$STROMA_BENCH_DOMAIN/_stroma/v0/openapi.json"

# A core MAS account: created now (first install), its password set again otherwise; then the real registration.
if [ "$CORE_BOOTSTRAP" = 1 ]; then
  dc exec -T mas mas-cli manage register-user -c /config/config.yaml --yes --ignore-password-complexity \
    --password "$PASSWORD_CORE" --display-name "Stroma ($STROMA_SENDER)" "$STROMA_SENDER" >/dev/null
  register "$STROMA_SENDER"
  dc restart synapse stroma >/dev/null
  wait_url "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/versions"
  wait_url "http://127.0.0.1:$STROMA_DAEMON_LOCAL_PORT/readyz"
  touch "$H/state/core-account"
  echo "core MAS account @$STROMA_SENDER created, then claimed by the registration"
elif [ "${STROMA_SENDER_MAS:-}" = 1 ]; then
  dc exec -T mas mas-cli manage set-password -c /config/config.yaml --ignore-complexity "$STROMA_SENDER" "$PASSWORD_CORE" >/dev/null 2>&1 || true
fi

# A developer's hook once the stack is up (overlay: hooks/after-up.sh, sourced: accounts or tokens of its services).
if [ -f "$B/hooks/after-up.sh" ]; then . "$B/hooks/after-up.sh"; fi

# The application-service account itself (@$STROMA_SENDER), registered through the appservice API (a MAS account
# exists already: "user in use", nothing to do).
curl -sS -o /dev/null -X POST -H "Authorization: Bearer $STROMA_AS_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"type\":\"m.login.application_service\",\"username\":\"$STROMA_SENDER\",\"inhibit_login\":true}" \
  "https://matrix.$STROMA_BENCH_DOMAIN/_matrix/client/v3/register" || true

# Test accounts (MAS): created once, password set again on every run.
for a in $ACCOUNTS; do
  IFS=: read -r u name role <<<"$a"; var="PASSWORD_${u^^}"; pw=${!var}
  if ! dc exec -T mas mas-cli manage register-user -c /config/config.yaml --yes --ignore-password-complexity \
       --password "$pw" --display-name "$name" "$u" >/dev/null 2>&1; then
    dc exec -T mas mas-cli manage set-password -c /config/config.yaml --ignore-complexity "$u" "$pw" >/dev/null 2>&1 \
      || dc exec -T mas mas-cli manage set-password -c /config/config.yaml "$u" "$pw" >/dev/null
  fi
done

# Credentials for people testing by hand: root only, never in the repository.
{
  echo "Stroma test bench ($(date -u +%F), source $SHA)"
  echo "Element: https://element.$STROMA_BENCH_DOMAIN  (homeserver https://matrix.$STROMA_BENCH_DOMAIN)"
  echo "Stroma account: @$STROMA_SENDER:$STROMA_BENCH_DOMAIN  (commands in a direct message: !help; API https://stroma.$STROMA_BENCH_DOMAIN/_stroma/v0)"
  echo "Stroma's device: @${STROMA_SENDER}_device:$STROMA_BENCH_DOMAIN  (encrypted command rooms, !secure in the direct message)"
  [ "${STROMA_SENDER_MAS:-}" = 1 ] && echo "Stroma's account is a MAS account (as Organyzm's core account): password $PASSWORD_CORE"
  echo "Verification page: https://stroma.$STROMA_BENCH_DOMAIN/_stroma/verify  user: stroma  code: $STROMA_VERIFY_CODE"
  for a in $ACCOUNTS; do
    IFS=: read -r u name role <<<"$a"; var="PASSWORD_${u^^}"
    printf '%-6s @%s:%s  role: %-7s password: %s\n' "$name" "$u" "$STROMA_BENCH_DOMAIN" "$role" "${!var}"
  done
  echo "Mailpit: ssh tunnel to 127.0.0.1:$STROMA_MAILPIT_LOCAL_PORT"
  echo "Capabilities: mail (send-email, through Mailpit), echo (bench; fake OAuth at 127.0.0.1:$STROMA_ECHO_LOCAL_PORT)"
} > "$SEC/test-accounts.txt"
chmod 600 "$SEC/test-accounts.txt"
echo "stroma bench installed: https://element.$STROMA_BENCH_DOMAIN (source $SHA)"
