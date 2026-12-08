# Tutorial 1: install Stroma next to a homeserver

Acme Studio wants to try Stroma on one machine before touching its real homeserver. This tutorial installs, from
nothing, a throwaway Synapse, Postgres and Stroma with Docker Compose, everything on loopback ports. The same steps
on a real homeserver are in [the installation guide](../install.md).

You need Docker (Compose v2), `curl`, `openssl` and about 2 GB of disk. Commands run in one directory,
`acme-stroma`, as a user who may run `docker` (prefix with `sudo` otherwise). Ports 8008 (Synapse) and 8009
(Stroma) must be free on 127.0.0.1; change them in `compose.yaml` if not.

## 1. The image

```bash
mkdir acme-stroma && cd acme-stroma
docker pull ghcr.io/organyzm/stroma:0.1.0
```

The image holds the daemon and the `stroma` command line. To build it yourself instead (`git`, BuildKit, 10 to 30
minutes and 4 GB more): `git clone --branch v0.1.0 https://github.com/organyzm/stroma.git && docker build -f
stroma/deploy/Dockerfile -t ghcr.io/organyzm/stroma:0.1.0 stroma`.

## 2. A throwaway Synapse

```bash
docker run --rm -v "$PWD/synapse:/data" -e SYNAPSE_SERVER_NAME=acme.test -e SYNAPSE_REPORT_STATS=no \
  ghcr.io/element-hq/synapse:v1.164.2 generate
```

`acme.test` is the domain of the Matrix IDs (`@lea:acme.test`). Federation stays unused.

## 3. Secrets and the registration

```bash
mkdir secrets
openssl rand -hex 32 > secrets/as_token
openssl rand -hex 32 > secrets/hs_token
openssl rand -hex 24 > secrets/postgres_password
echo "postgres://stroma:$(cat secrets/postgres_password)@postgres:5432/stroma" > secrets/database_url
openssl rand -hex 32 > secrets/capabilities_key
chmod 600 secrets/* && sudo chown 10001 secrets/*

sudo docker run --rm --entrypoint stroma \
  -e STROMA_AS_TOKEN="$(sudo cat secrets/as_token)" -e STROMA_HS_TOKEN="$(sudo cat secrets/hs_token)" \
  stroma-daemon register --server-name acme.test --url http://stroma:8009 | sudo tee synapse/stroma-registration.yaml >/dev/null
printf '\napp_service_config_files: [/data/stroma-registration.yaml]\n' | sudo tee -a synapse/homeserver.yaml >/dev/null
```

The registration gives Stroma the exclusive namespace `@stroma`, `@stroma_*` on `acme.test`, and tells Synapse to reach
the daemon at `http://stroma:8009` (its name on the compose network).

## 4. Stroma's configuration

`stroma.toml`:

```toml
[http]
bind = "0.0.0.0:8009"

[matrix]
homeserver_url = "http://synapse:8008"
server_name = "acme.test"
as_token_file = "/config/secrets/as_token"
hs_token_file = "/config/secrets/hs_token"

[database]
url_file = "/config/secrets/database_url"

[api]
public_url = "http://127.0.0.1:8009"

[openid.servers]
"acme.test" = "http://synapse:8008"

[graph]
kinds = "organyzm"

[authz]
model = "stroma/default"

[log]
format = "pretty"
```

- `public_url` is where browsers, MCP clients and capabilities reach Stroma; loopback is enough for this tutorial.
- `[openid.servers]`: `acme.test` is not a real domain, so Stroma is told where Synapse answers OpenID checks.

## 5. Compose

`compose.yaml`: [`deploy/compose.example.yaml`](../../deploy/compose.example.yaml) with Synapse added.

```yaml
name: acme-stroma

services:
  synapse:
    image: ghcr.io/element-hq/synapse:v1.164.2
    volumes: ["./synapse:/data"]
    ports: ["127.0.0.1:8008:8008"]
    restart: unless-stopped

  postgres:
    image: postgres:18-alpine
    environment:
      POSTGRES_USER: stroma
      POSTGRES_DB: stroma
      POSTGRES_PASSWORD_FILE: /run/secrets/postgres_password
    secrets: [postgres_password]
    volumes: [stroma-db:/var/lib/postgresql]
    restart: unless-stopped

  stroma:
    image: ghcr.io/organyzm/stroma:0.1.0
    command: ["--config", "/config/stroma.toml"]
    volumes:
      - ./stroma.toml:/config/stroma.toml:ro
      - ./secrets:/config/secrets:ro
    ports: ["127.0.0.1:8009:8009"]
    depends_on: [postgres, synapse]
    restart: unless-stopped

secrets:
  postgres_password:
    file: ./secrets/postgres_password

volumes:
  stroma-db:
```

```bash
docker compose up -d
until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done; echo    # the daemon migrates Postgres first
curl -fsS http://127.0.0.1:8009/healthz; echo
curl -fsS http://127.0.0.1:8009/_stroma/v1/version; echo
```

## 6. Stroma's account and the people

Synapse creates the application service's own account, `@stroma`, when it loads the registration; the `as_token`
acts as it:

```bash
curl -fsS -H "Authorization: Bearer $(sudo cat secrets/as_token)" http://127.0.0.1:8008/_matrix/client/v3/account/whoami; echo
```

```json
{"user_id":"@stroma:acme.test","is_guest":false}
```

Lea runs the studio, Tom works on projects, Ms Dupont is a client:

```bash
for u in lea tom dupont; do
  docker compose exec synapse register_new_matrix_user -c /data/homeserver.yaml --no-admin -u $u -p "$u-password-change-me"
done
```

A Matrix access token for each, used by the command line in the next tutorials:

```bash
login() { curl -fsS -X POST -d "{\"type\":\"m.login.password\",\"identifier\":{\"type\":\"m.id.user\",\"user\":\"$1\"},\"password\":\"$1-password-change-me\"}" \
  http://127.0.0.1:8008/_matrix/client/v3/login | sed -E 's/.*"access_token":"([^"]+)".*/\1/'; }
login lea > lea.token; login tom > tom.token; login dupont > dupont.token
```

## 7. The command line

`stroma` is in the image. It signs in like a widget: the Matrix token asks Synapse for an OpenID token, which Stroma
checks with Synapse and exchanges for a session. A shell function runs it in the daemon's container, as one person:

```bash
as() { who=$1; shift; docker compose exec -T -e STROMA_MATRIX_TOKEN="$(cat $who.token)" stroma \
  stroma --api http://127.0.0.1:8009 --homeserver http://synapse:8008 "$@"; }
as lea whoami
```

```json
{
  "kind": "person",
  "user_id": "@lea:acme.test"
}
```

Stroma is installed. Next: [the organisation](02-organisation.md).

## Clean up

```bash
docker compose down -v && cd .. && sudo rm -rf acme-stroma
```
