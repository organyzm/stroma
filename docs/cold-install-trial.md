# Cold install trial (2026-12-08)

Can a third party install Stroma on their homeserver **with the documentation alone**? On 2026-12-08 the tutorials were
followed command by command on a clean, throwaway project on the bench server (Docker 29.9, Compose 5.7), starting from
an empty directory and a Synapse generated for the occasion. Every gap between the documentation and reality was fixed
in the documentation (or in the code, where the code was wrong) and the step run again. Full transcript (commands and
outputs): `stroma-bench-runs/2026-12-08-stroma-12-cold.txt` on the operations machine (not in the repository).

## Set-up

- A project directory `/opt/stroma-cold/acme-stroma`, compose project `acme-stroma`, loopback ports 8008 and 8009 only,
  no reverse proxy, no TLS, its own network: no service shared with the benches (except Docker's build cache: the image was
  built under the benches' image lock).
- The source: the repository is private until publication, so `git clone` was replaced by the same tree (`git
  archive` of the branch); every other command is the documentation's.
- Run as root (the tutorials' `sudo` lines included).

## What ran

| Step | Documentation | Result |
|---|---|---|
| Image | [tutorial 1](tutorials/01-install.md) §1 | built (release, 3 min with a warm cache) |
| Synapse 1.164.2 | §2 | generated, SQLite, federation listener (OpenID) |
| Secrets, registration | §3 | `stroma register`, Synapse loads it |
| Configuration, compose | §4, §5 | Postgres 18, daemon ready, migrations run |
| Accounts | §6 | `@stroma` (created by Synapse), Lea, Tom, Ms Dupont |
| Command line | §7 | `as lea whoami`: `@lea:acme.test`, `person` |
| Organisation | [tutorial 2](tutorials/02-organisation.md) | Acme > Clients > Dupont Bakery > Website redesign > Homepage > Write copy; spaces for the organisation and projects; `kind_not_allowed`; search, move preview, rename, former slug resolved |
| Roles | [tutorial 3](tutorials/03-roles.md) | grants, `can` with reasons, visibility, a member refused `role.grant`, the last owner kept, Tom's journal |
| Capability | [tutorial 4](tutorials/04-capability-typescript.md) | SDK built, `quotes` written, manifest generated, `stroma install`, enabled on Acme; Tom's `quotes.draft` done; his `quotes.send` held for Lea, in her approvals; Lea's done at once; Ms Dupont refused |
| Agent | [tutorial 5](tutorials/05-mcp-agent.md) | agent account, OpenID token exchanged for an MCP token, MCP `initialize`, `whoami`, a call for Tom refused (`no_delegation`); the grant denied without `[requests]`; requests on: Stroma's device created on plain Synapse (MSC4190), the grant held for Tom's device, `tools/list` |
| Operations | [operations](operations.md) | `/healthz`, `pg_dump`, `stroma rebuild` (0 differences), `--check-config` |
| Clean up | tutorial 1, end | containers, volumes, network, images, directory removed; other projects untouched |

**Not run here**: Tom confirming the delegation from his own verified device (Element, emojis on `/_stroma/verify`) and
Lea approving from hers: they need a person's Matrix client with end-to-end encryption. The test bench covers them with a
scripted client (REQUESTS, APPROVAL and MCP series: Q3-Q5, P6, M4-M8). TLS, a reverse proxy, MAS and OpenFGA were not
part of the trial either (the bench runs them).

## Gaps found and fixed

Documentation:

1. Synapse's generated `homeserver.yaml` ends without a newline: the `echo … >>` adding `app_service_config_files`
   landed in a comment. Now `printf '\n…\n'`.
2. The health checks ran before the daemon listened (it migrates Postgres first): `curl: (56)`. Now a wait on `/readyz`.
3. Creating `@stroma` answered `M_USER_IN_USE`: Synapse creates the application service's own account. Now a `whoami`
   check, the creation kept for other homeservers.
4. Agent accounts: with MSC4190 a registration must say `inhibit_login: true` (`M_APPSERVICE_LOGIN_UNSUPPORTED`), so
   there is no access token to ask an OpenID token with; the operator asks it with the `as_token` (`?user_id=`).
5. `delegation.grant` through the API is **denied** without `[requests]` (the documentation said held): the tutorial
   now turns requests on, and the installation guide says what happens either way.
6. MCP tokens and sessions live in the daemon's memory: after a restart the agent signs in again (tutorial 5).
7. `internal` visibility opens the whole tree to every member of the organisation, guests included (tutorial 3 said
   each saw their branch).

Examples of output (IDs, `can` answers, errors) were replaced by the real ones.

Code (commits of stroma-12):

1. `stroma-sdk` did nothing when run through npm's `node_modules/.bin` link (its "am I the program" check compared
   unresolved paths): `manifest` wrote no file and exited 0. Fixed, with a test.
2. A new volume for Stroma's device crypto store (`/var/lib/stroma`) belonged to root: `Permission denied`, the device
   never started. The image now creates the directory for its user.
3. `stroma install` printed actions with their prefix twice (`quotes.quotes.draft`).

## Verdict

Stroma installs on a fresh Synapse with the documentation alone, as far as a homeserver, the API, the command line, a
TypeScript capability and an MCP agent go. What needs a person's encrypted client (verifying Stroma, approving,
delegating) is documented and tested on the bench, not in this trial.

## Again with `stroma init` (2026-12-12, stroma-17)

The installation became one gesture of the administrator, so the trial was run again on the bench server, throwaway
project `/opt/stroma-cold/acme-stroma`, the image built from the branch (tagged locally; the published 0.1.0 has no
`stroma init`), [tutorial 1](tutorials/01-install.md) command by command, then the start of
[tutorial 2](tutorials/02-organisation.md) from the command line.

| Step | Result |
|---|---|
| Synapse 1.164.2 generated, Lea, Tom and Ms Dupont registered | done |
| `stroma init --homeserver …` without `--owner` | refused, exit 2, the usage printed |
| `stroma init --homeserver … --homeserver-internal … --network … --owner @lea:acme.test --public-url … --synapse synapse/homeserver.yaml --synapse-path …` | exit 0: `secrets/` (six files, readable by the daemon's user only), `stroma-registration.yaml`, `stroma.toml` with `[setup] owners = ["@lea:acme.test"]`, `compose.yaml`; `homeserver.yaml` loads the registration, its copy `homeserver.yaml.stroma-backup-<time>` kept |
| `stroma init` again | refused: `stroma.toml` exists, nothing touched (exit 1) |
| `docker restart synapse`, `docker compose up -d` | `/readyz` ok, `/_stroma/v1/version`; log `installation setup="pending" owners=@lea:acme.test`, then `setup: waiting for the owner's first device before the questionnaire` (Lea has no Element session yet: a token from a password login has no encryption keys) |
| `as lea whoami` | `@lea:acme.test`, `person` |
| Tutorial 2 without Element: `as lea init "Acme Studio"`, `nodes create Clients` | created; Tom's `nodes create` refused (no role); the log then says `setup: spaces exist without it, skipped (an instance already configured)` |
| `stroma owner --node … --user @tom:acme.test` (rescue, next to the daemon) | journaled `role.grant`; Tom's `nodes create` then done |
| Clean up | containers, volumes, networks, image tag and directory removed |

The setup itself (Lea's command center and Impulse, Stroma's verification request, the questionnaire in a thread, the
kinds' poll, the approval by poll, Tom reading "Approved by") needs a person's encrypted client: it runs in Element Web
on the test bench (`site/captures/setup-run.sh`, an overlay that names Lea and Tom owners). Element X was not tried.
