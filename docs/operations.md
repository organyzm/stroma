# Operations

Running Stroma day to day: health, logs, backups, restores, checks, upgrades, rescue. Commands assume the compose
installation of the [installation guide](install.md) (`docker compose exec stroma …` runs a command in the daemon's
container).

What is on this page is **outside actions**, on purpose: it is what the administrator does when Stroma itself is not the
answer (it is down, or nobody can act any more). Everything the organisation does, its setup and its settings included,
is an action ([actions](actions.md#the-instance-its-setup-and-its-settings)).

## Health and logs

- `GET /healthz`: the daemon is up. `GET /readyz`: Postgres answers. `GET /_stroma/v1/version`: the API version, the
  daemon's version and the event namespace.
- Logs are JSON lines on standard output (`[log] format = "pretty"` for people), one per transaction and per event;
  `STROMA_LOG` overrides the filter (`STROMA_LOG=info,stroma_matrix=debug`).
- Every call is in Postgres (`action_calls`), refused ones too; each person reads their own journal (`stroma calls`).

## What to back up

| What | Where | Lost means |
|---|---|---|
| **Postgres** | the database of `[database]` | everything: the tree, roles, history, held calls, sealed accounts, delegations. The source of truth. |
| `as_token`, `hs_token` | your secrets | write a new registration with new tokens (the sender stays `@stroma`, the rooms stay Stroma's) |
| `capabilities_key` | your secrets | every sealed account is unreadable: set them again |
| Crypto store of Stroma's device | `[requests] store_path` (`state/` with `stroma init`) | a new device and identity: every person verifies Stroma again |
| Capabilities' state and signing secrets | your services | what each service keeps (the SDK's `STATE_DIR`: answers of done calls) |
| The homeserver | its own backups | the rooms and their history (Stroma rebuilds its projection, not your messages) |

```bash
docker compose exec -T postgres pg_dump -U stroma -Fc stroma > stroma-$(date +%F).dump
```

Restore into an empty database (daemon stopped), then start the daemon:

```bash
docker compose stop stroma
docker compose exec -T postgres pg_restore -U stroma -d stroma --clean --if-exists < stroma-2026-12-08.dump
docker compose start stroma
```

## Rebuild and compare

Postgres derives tables from what it holds; `stroma rebuild` recomputes them and compares, read-only unless `--fix`:

```bash
docker compose exec stroma stroma rebuild --config /config/stroma.toml          # exit 0: nothing differs
docker compose exec stroma stroma rebuild --config /config/stroma.toml --fix    # writes the difference (tables locked)
```

It covers the ancestors table (from the edges) and, with `[openfga]`, the OpenFGA tuples. `stroma authz compare --config …
[--fix]` compares the tuples alone; the daemon does it every night at `[authz] compare_hour_utc` (`compare_fix` writes the
difference), and the last report is in `authz_meta.last_compare`.

**Matrix follows Postgres.** The projection writes spaces, links, levels, names and widgets from the change feed, and the
default flow `stroma/default/reconcile` compares every room with the graph every `[graph] reconcile_interval_secs` (600
by default), every night at 03:00 UTC, and a room at once when someone changes its structure by hand: a hand-made change
in a room Stroma created is corrected; one in an adopted room is reported. `!flows` lists Stroma's flows; an owner named
at installation may stop or start one (`!stop-flow`, `!start-flow`).

## The setup's state

`installation setup=…` in the log at start: `off` (no owners named), `pending` (the questionnaire is in the owners'
Impulse), `done`, `skipped` (spaces existed: an instance already configured). It lives in `instance_settings` (key
`setup`), next to the kind set chosen by `kinds.set` and the model chosen by `model.set` (applied at the next start;
the log says `authorization model chosen by model.set`). Changing the owners named at installation is the
administrator's: `[setup] owners` in `stroma.toml`, then a restart.

## Rescue: an organisation without owners

Every root keeps an owner (the last one cannot leave); an organisation can still lose all of them (accounts closed,
people gone). The administrator gives the role back, outside actions, next to the daemon:

```bash
docker compose exec stroma stroma owner --config /config/stroma.toml --node acme~ab12cd --user @lea:acme.example
```

It is journaled as `role.grant` by Stroma with the reason "rescue by the administrator"; the daemon then invites the
person to the rooms and opens their command center.

## Placing existing spaces after a change of kinds

A model may change where a kind lives once spaces of it exist (a person's own space that was a root now sits under her
organisation, as a barrier: `inherit: false`). When that kind may not be moved (`move: false`), nobody can range the
existing ones through actions; the operator does it once, outside actions, from a list `[{node, to, name?}]` (key,
`slug~key` or alias):

```bash
docker compose exec -T stroma stroma place --config /config/stroma.toml --file - < placements.json          # dry run
docker compose exec -T stroma stroma place --config /config/stroma.toml --file - --apply < placements.json
```

Everything else of a move holds (the parent's `children`, cycles, `unique`, archives); the Authorizer is not asked, so
what only it checks (`one_per_person`) is the list's to respect. Each entry is one transaction, journaled `space.move`
(and `space.rename` with a `name`) by Stroma with the reason "placed by the operator"; the daemon recomputes rooms and
tuples from the outbox. Played again, a space already in place writes nothing. Deploy the new model first, restart
the daemon (the store reads barrier kinds at start-up), place, then `stroma authz compare --fix`.

## Upgrades

1. Pull the new image (`docker pull ghcr.io/organyzm/stroma:<version>`, then change the tag in `compose.yaml`), or build
   it from the source at that version (`docker build -f deploy/Dockerfile -t stroma-daemon .`). Read the
   [CHANGELOG](../CHANGELOG.md) first.
2. Back up Postgres.
3. `docker compose up -d stroma`: migrations run at start-up, in order, once.

The API keeps its routes within a version (`/_stroma/v1`; `/_stroma/v0` is an alias kept for URLs already handed
out). The event namespace (`EVENT_NS`, `me.organyzm.stroma`) is kept in 0.1 and may be renamed once before 1.0, with a
migration: until then, treat state events as internal ([events](events.md)).

## Accounts, tokens, capabilities

- **A new capability or manifest**: `stroma install <capability.toml> --url …`, add the entry it prints to `stroma.toml`,
  restart the daemon ([capabilities](capabilities.md)).
- **Rotating `as_token`/`hs_token`**: write a new registration (`stroma register`), give it to the homeserver, update
  the daemon's secrets, restart both.
- **Agents' accounts** (`@stroma_agent_*`): created by the operator with the `as_token` ([tutorial 5](tutorials/05-mcp-agent.md)).
- **Bringing an existing tree in**: `stroma import` ([migration](migration.md)).
- **Moving a branch to another Stroma**: `stroma export`, `stroma import` of the package, `stroma transfer
  receipt|close|rollback|purge` ([transfer](transfer.md)).
- **A node below a parent held by another Stroma**: `stroma remote servers` (the organisation's owner lists the server),
  `stroma remote offer` (parent), `stroma remote accept` (child); `stroma remote list` shows each link's last answer and
  error; `[remote] refresh_secs` / `stale_after_secs` bound the delay and the threshold ([remote](remote.md)).
- **A person's identity reset** (new master key): their requests are refused until they verify Stroma again or an owner
  vouches for them ([requests](requests.md)).
