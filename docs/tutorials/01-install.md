# Tutorial 1: install Stroma next to a homeserver

Acme Studio wants to try Stroma on one machine before touching its real homeserver. This tutorial installs, from
nothing, a throwaway Synapse, then Stroma with **one gesture**, `stroma init`. The same steps on a real homeserver are in
[the installation guide](../install.md).

You need Docker (Compose v2), `curl` and about 2 GB of disk. Commands run in one directory, `acme-stroma`, as root (or
with `sudo`). Ports 8008 (Synapse) and 8009 (Stroma) must be free on 127.0.0.1.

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
docker network create acme
docker run --rm -v "$PWD/synapse:/data" -e SYNAPSE_SERVER_NAME=acme.test -e SYNAPSE_REPORT_STATS=no \
  ghcr.io/element-hq/synapse:v1.164.2 generate
docker run -d --name synapse --network acme -p 127.0.0.1:8008:8008 -v "$PWD/synapse:/data" \
  ghcr.io/element-hq/synapse:v1.164.2
```

`acme.test` is the domain of the Matrix IDs (`@lea:acme.test`). Federation stays unused. Lea runs the studio, Tom works
on projects, Ms Dupont is a client:

```bash
for u in lea tom dupont; do
  docker exec synapse register_new_matrix_user -c /data/homeserver.yaml --no-admin -u $u -p "$u-password-change-me"
done
```

## 3. The gesture: `stroma init`

Lea will own the organisation:

```bash
docker run --rm --network host --user 0 -v "$PWD:/work" -w /work --entrypoint stroma ghcr.io/organyzm/stroma:0.1.0 \
  init --homeserver http://127.0.0.1:8008 --homeserver-internal http://synapse:8008 --network acme \
       --owner @lea:acme.test --public-url http://127.0.0.1:8009 \
       --synapse synapse/homeserver.yaml --synapse-path /data/stroma-registration.yaml
```

```text
Stroma is ready to start, for acme.test (homeserver: Synapse).
Written in .: secrets/ (private), stroma-registration.yaml, stroma.toml, compose.yaml.
Synapse: synapse/homeserver.yaml now loads /data/stroma-registration.yaml (copy of before: synapse/homeserver.yaml.stroma-backup-…). Restart Synapse.

Next: docker compose up -d   (then route /_stroma/ on your public host to 127.0.0.1:8009)
At its first start, Stroma opens for each owner (@lea:acme.test) a command center and a room "Impulse", …
```

- `--homeserver-internal` and `--network`: the daemon joins Synapse's network `acme`; Synapse reaches it at
  `http://stroma:8009`, it reaches Synapse at `http://synapse:8008` (also for people's OpenID tokens: `acme.test` is not
  a real domain).
- `--public-url`: where browsers reach Stroma; loopback is enough here.

Look at what it wrote: `stroma.toml` (with `[setup] owners = ["@lea:acme.test"]`), `compose.yaml`, `secrets/` (readable
by the daemon only) and `stroma-registration.yaml`.

## 4. Start

```bash
docker restart synapse
docker compose up -d
until curl -fsS http://127.0.0.1:8009/readyz; do sleep 2; done; echo    # the daemon migrates Postgres first
curl -fsS http://127.0.0.1:8009/_stroma/v1/version; echo
docker compose logs stroma | grep -E 'installation|questionnaire'
```

```text
… installation setup="pending" owners=@lea:acme.test
… setup: waiting for the owner's first device before the questionnaire owner=@lea:acme.test
```

Stroma waits until Lea signs in with Element (a message encrypted before her first device exists could never be read
by it); a few seconds after she does, the log says `setup: questionnaire sent in Impulse`.

```text
```

## 5. The setup (Element)

With an Element pointed at `http://127.0.0.1:8008`, Lea signs in and finds two rooms with Stroma: her **command
center** and **Impulse**. She accepts Stroma's verification request (the emojis are also on
`http://127.0.0.1:8009/_stroma/verify`, user `stroma`, code in `secrets/verify_code`). In Impulse, the thread of the
welcome message asks the organisation's name ("Acme Studio"), then its kinds (the poll: "Organisation › Team, Folder or
Project › Deliverable › Task"). Then Stroma asks her to approve the setup (a poll): she approves, and reads "Approved by
@lea:acme.test: the organisation "Acme Studio" is set up".

**Without Element**, skip it: tutorial 2 creates the organisation from the command line; the setup is then no longer
offered (spaces exist).

## 6. The command line

A Matrix access token for each person, used by the command line in the next tutorials:

```bash
login() { curl -fsS -X POST -d "{\"type\":\"m.login.password\",\"identifier\":{\"type\":\"m.id.user\",\"user\":\"$1\"},\"password\":\"$1-password-change-me\"}" \
  http://127.0.0.1:8008/_matrix/client/v3/login | sed -E 's/.*"access_token":"([^"]+)".*/\1/'; }
login lea > lea.token; login tom > tom.token; login dupont > dupont.token
```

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
docker compose down -v && docker rm -f synapse && docker network rm acme && cd .. && rm -rf acme-stroma
```
