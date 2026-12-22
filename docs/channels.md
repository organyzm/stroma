# Channels (stroma-channels)

A space can be **connected to places of outside chat services**: a Discord channel, a Signal group. What is written
there is written in the space's room, and back; people there call the space's own agent as they would in Matrix.

One **trunk** (the crate `stroma-channels`, run by the daemon) and one **adapter** per service. The trunk keeps the
links, the identities, the sessions people give it, the common model of messages, the agent's call, the commands and
the entries; an adapter carries one account of one service (a bot, a number) and says what it can do in its **sheet of
capabilities**. The trunk never names a service; Stroma never names an agent other than the node's own.

## The rule: a linked person writes in her own name

A person of the outside **links** her account to her Matrix account once. From then on the connector writes her messages
into Matrix **as her**, with a session she gave it: a device of hers named "<Channel> (connector)" in her list of
devices, got from her own sign-in at the authentication service (MAS), its tokens sealed in Postgres, never journaled.
Stroma, the model and the agents see her as herself (never a puppet account, which an agent would rightly ignore). She
closes it from her list of devices or with `identity.unbind`.

Someone who is not linked takes part as a **guest**: an account of Stroma's namespace,
`@<user_prefix>ch_<platform>_<id>` named "<Name> (<Channel>)", with the role `guest` on the space and nothing more.
A guest who calls the agent gets "link your account" from the connector; the agent is not called (no mention, and the
`@<agent>` of the text neutralized).

## Linking

| How | What happens |
|---|---|
| `link` in a private message to the connector | a **one-time link** (10 minutes, only its SHA-256 kept) to `/_stroma/channels/link/<token>` (or the application's page, `[channels] link_page`); its button (nothing happens on GET: services preview links) goes to MAS, the person signs in, MAS gives a session for a new device; `identity.bind` |
| the service's own sign-in (`oauth_identity`: Discord) | `POST /_stroma/v1/channels/{channel}/identity` gives the service's sign-in address; its way back proves the outside account, then MAS as above (the same Matrix account must sign in) |
| installing the connector in a host (Discord) | links the person who installs, the same way |

`identity.bind {channel, external_id, pending}` is **device-only** (its manifest says `device = true`): asked by the page
(a server session), it waits for the person's confirmation from her own verified device, in her Impulse room. An
identity holds for every account of the same service (a person linked through one Discord bot is linked for all).
Outside accounts are known by a stable ID: Discord's user ID, Signal's ACI (never the phone number).

**Private only** (`[channels] link_private_only = true`): the command to link written in a place of several people (a
Signal group, a Discord channel; with the prefix, or the word alone) sends no link: the connector answers there that it
happens in private (`private_only`: "Mmmh, shall we do this in private instead? Send me `!link` in a private
conversation so I can connect your Signal number to your Acme account.").

**Her own space of the channel** (`[channels.private_space]`): once `identity.bind` is done, the connector makes the
person's own space of that account's `private_kind` when she has none (a linking again reuses it, never a second),
named after the channel, **by her** (she owns it, the model decides as for any `space.create`): under her own node of
`parent_kind` (made too, at the top, named `parent_name` in her language, when she has none), its agent let in (role
`agent_role`) when the parent's agent is present there (`agent_permission`), as an application gives the agent to every
space it makes. These calls carry the proof of the device the linking was confirmed from (as a capability's sub-calls
do); without one (a held linking decided later), a device-only grant waits for her device as any other. A person linked
before her account had a kind of its own: `link` again makes the space (and her private conversation goes meanwhile to
her space of `[channels] private_kind`). Then a **welcome** in private: `welcome` (the agent is there: "Here you talk
directly with <Agent>…") or `welcome_no_agent` (where her messages go, how to let the agent in), both saying how to
connect a group (`!connect`).

**People linked before** (`[channels.private_space] backfill`, default true): when the connector starts, each person
linked on an account whose `private_kind` she has never owned (an archived one counts: never a second) gets her own
space of the channel, made as at a linking (by her, without a device's proof: a device-only grant of its agent waits for
her device as any other), then a word in private: `space_ready` (the agent is there) or `space_ready_no_agent`.

**Her own space and her private conversation stay whole** (`[channels] private_mirror`, default true): what she writes
from an application in her own space of a channel (an account's own `private_kind`, not the shared `[channels]
private_kind`) goes back to her private conversation with that channel, prefixed (`from_app`: "You (app): …",
"Vous (appli) : …"); never what the connector wrote there itself (her messages from outside), never an edit, never the
agent's answers (they come back as answers, below).

## Connecting a place

Two ways in, one action, `channel.link {node, channel, place}` (the right to **manage** the space; never a space of an
`encrypted` kind):

- **from the place**: the connector's account is added there; it says hello and **copies nothing**. A linked member writes
  `!connect` (`!relier`; the slash command `/connect` on Discord): she gets a one-time link in private to the page of
  choice, `/_stroma/channels/connect/<token>` (JSON: `GET /_stroma/v1/channels/connect/{token}`): the spaces she may
  manage, each with the people of the place who would see everything without being members ("they enter as guests").
  Anyone linked may ask; the right to manage the space decides.
- **from Stroma** (an application): `channel.create_place {node, channel, name?}` makes the place and links it at once: a
  Discord channel in the organisation's server, in a category named after the space of the first level under it (a
  team), **private** by default (`place_acl`): only the outside accounts linked to the people of the space's room see it,
  recomputed whenever roles or links change; a public space's place is open. A Signal group gets an invitation link
  that waits for an administrator (the connector, which admits by `channel.admit`).

The place and the room are told (an announcement in the place, its description set, a notice of `@stroma` in the room).
`channel.unlink {node, channel?, place?}` (manage), `!disconnect` (`!délier le salon`), or the space archived: both sides
are told, nothing is copied any more, the connector leaves the place (a place it made is kept read-only in an
"Archives" category instead). Leaving a place takes no role away.

## Hosts

Some services have a level above the place (`host = "required"`: a Discord server). `POST /_stroma/v1/channels/{channel}/install
{node}` gives the installation's address (Discord: scopes `bot applications.commands identify`, permissions
275683331153: view, manage channels and roles, webhooks, messages); its way back carries the host, and Stroma attaches it
with `channel.attach_host {node, channel, host, proof}` (manage; the proof is one-time, for that person and that host).
`channel.create_place` uses the host attached to the space or above. `channel.detach_host` undoes it.

## Entries

When someone enters a connected place the connector **declares** it with `channel.admit {link, external_id}`, called for
the person who connected the place (she accepted that people of the place come in as guests): a linked member writes as
herself; a linked person who is not a member asks for access (`access.request`, decided by who gives roles there) and
writes as a guest meanwhile; someone not linked gets a guest account and its role (or nothing with `[channels]
unlinked = "refuse"`). Where the connector **administers** the place (Signal groups with approval), it applies the
decision (it **filters**); otherwise it only declares (the connector need not be an administrator).

## Messages

The common model: text (markdown), mentions, reply, attachments, edit, reaction, deletion, both ways. Every event the
connector writes into Matrix carries `EVENT_NS.channel.v1 {channel, place, id, guest?}` and is never sent back (no loop);
the outside message's ID is kept with its event (`channel_messages`) so that edits, deletions, reactions and replies follow.
Out of Matrix: with `impersonate` (a Discord webhook) under the author's name and avatar, otherwise "**Name**: …"; cut to
`max_len`; in the service's dialect (`markdown`). Attachments travel as links (see ECARTS).

## The agent

"@<agent_name>" in a place (or a command of `[channels] agent_commands`, `/glia`) from a linked member: the message carries
`m.mentions` of the space's own agent (`[channels] agent`, else `[agents] node_agent` with the node's key), as an
application would. A private conversation with the connector goes to the person's own space (`[channels] private_kind`) in
the organisation she chose (`!org <name>`, needed when she has several), the agent always mentioned; the agent's answers
there come back to her in that private conversation. Where the service edits private messages (`direct_edit`: Signal,
Discord), an answer is **one message in answer to hers** (quoting it), sent at once and edited while the agent works,
without the agent's name before it (the conversation is with the agent): its edits are grouped (3 s apart at least, only
the last state of the meantime goes), counted against `edit_max` (Signal: 10 per message), a passing state (a message or
an edit marked `<EVENT_NS>.progress: true`) never taking the last edit, kept for the end; each edit quotes her message
again (Signal drops the quote of an edited message whose edit does not carry it). No edit left, an edit refused or too
late: the end goes as a new message in answer to hers, once unchanged for a few seconds. The message sent is kept in the
store (place `@<her account>|<her message>`), so that the edits of an answer still go to it after a restart. Elsewhere
their last state goes, once unchanged for a few seconds, prefixed with the agent's name. With `edit`, the
agent's answer and its edits (`m.replace`) become one message edited in place; without, only its last state goes, after
`coalesce_ms`.

**Presence** (where the sheet says the service has it): each message the connector takes in (copied into a space, or
from a private conversation) gets a **read receipt** (`read_receipts`, `[channels] read_receipts`, default true); a
message that calls the agent shows **"writing…"** in its place or private conversation (`typing`, `[channels] typing`,
default true), said again every 8 seconds while the agent works, stopped when its answer goes back out (in private: once
the answer is sent), and after `[channels] typing_max_secs` (120) whatever happens. A message the connector ignores (a
place nobody linked, a person refused) gets neither; a guest's call of the agent no "writing…" (the agent is not called).

## Questions: agreements and buttons in the outside service (oz-confirmations)

- **A call held for a linked person** (it waits for her, `by: self`, or for a list she is in) is put to her in her
  private conversation: message 1, the request in a sentence (`ask_server`: who asks, the action in words —
  `[channels.labels]` `"<action>.<fr|en>"`, else its label —, the space, a short line of its input); message 2, how to
  answer (`ask_reply`: « Réponds « oui » ou « non » (ou 👍 / 👎) »). Her answer decides it: « oui », « non », « ok »,
  « yes », « no »… or 👍 / 👎 in reaction to either message; the connector sends `approval.decide` for her with her
  session, which the core takes **at the level `server` only** ([approval](approval.md#levels-of-agreement-oz-confirmations)).
  A call of level `device` is told with where to decide (`ask_device`, `{page}` = `[channels] approvals_page`) and an
  answer here is refused with that sentence (`ask_device_only`). What she asked herself from an application is not
  repeated; a call is put once (`channel_asks`), and only calls held after the connector started (no flood at a
  restart); one decided elsewhere closes its question.
- **A message with buttons** in a linked place or in her own space of the channel — a poll (MSC3381, unstable or
  stable), or a message carrying `<EVENT_NS>.choices {options: [{label, value}]}` — becomes its question, then
  « Réponds « A », « B » ou « C » » (`ask_choose`). An answer naming a choice (its label, emoji and case aside, or its
  number) within `[channels] answer_window_secs` (600) is the click: her poll response, or her reply naming it
  (`<EVENT_NS>.choice {value}`), written as her; anything else is an ordinary message (the agent gets it). In a
  place, anyone of the place answers.
- **Several questions open**: a bare answer goes to the last one; quoting a question (replying to it, where the service
  gives the ID of what it sent: Signal, the fake adapter; `Adapter::direct_id`, `Adapter::message_key`) answers that one.
  👍 / 👎 count on a question about a held call only.
- **The agent's own message** saying it waits for her (a content pointer of `[channels] held_pointers`, default
  `/<EVENT_NS>.approval.v1/call_id`) is not repeated in private: the question is. Her own space keeps the trace: the
  question asked (`ask_trace`) and her answer (`ask_trace_answer`), as notices of Stroma.
- `[channels] asks = false` turns all of it off.

## Commands

One logic, written as slash commands or words (`commands`): `link`/`lier`, `unlink`/`délier` (in private, with or
without the prefix: `lier`, `!lier`, `link`, `!link`), `connect`/`relier`, `disconnect`/`délier le salon` (in a place,
with the prefix `!`), `org`, `help`/`aide`. The answer speaks the language of the word used; once the person is
linked, **her own language** when an application keeps it in her account data (`[channels] language_account_data`, its
field `language_key`, read with her session: `fr`, `en`, `fr-FR`…; anything else: the word's); a person not linked
writing something else in private: the language of her last command, else `[channels] language`.

Every sentence of the connector may be replaced by the configuration (`[channels.texts]`, `<sentence>.<fr|en>`, the
names of `commands::Say::key`: `hello`, `link_first`, `link_here`, `private_only`, `welcome`, `welcome_no_agent`…), with
the same holes: `{link}`, `{connect}`, `{name}` (the account's name), `{app}` (`[channels] app_name`), `{identity}`
(what a person links: "Signal number", "Discord account", else "<name> account"), `{place}` ("group", "channel", else
"place"), `{agent_label}`, `{space}`, `{user}`… An account's words (`identity`, `place`) are the adapter's unless
`[[channels.accounts]] words` says otherwise.

## The sheet of capabilities

| Field | Meaning | Discord | Signal |
|---|---|---|---|
| `impersonate` | post under another name and avatar | yes (webhook) | no (prefix) |
| `edit`, `edit_secs` | edit afterwards, for how long (0: always) | yes, 0 | yes, 86400 |
| `commands` | `slash` or `text` | slash | text |
| `create_place` | the connector makes places | yes | yes (groups) |
| `host` | `none` or `required` (a level above places) | required (server) | none |
| `place_acl` | private places opened to chosen accounts | yes (overwrites) | no |
| `oauth_identity` | the service's own sign-in proves an account | yes (identify) | no |
| `history_import` | import a place's history (never used) | no | no |
| `join_approval` | entries wait for an administrator | no | yes |
| `max_len`, `markdown`, `rate` | longest text, dialect, messages per second | 2000, commonmark, 5 | 2000, plain, 1 |
| `coalesce_ms` | without edits: how long a message waits for its edits | — | 4000 |
| `typing` | the account shows it is writing | yes (trigger typing, fades by itself) | yes (`sendTyping`, stopped) |
| `read_receipts` | the account tells an author her message was read | no | yes (`sendReceipt`, read) |
| `direct_edit` | private messages are edited too (`direct_reply`, `direct_edit`) | yes | yes (`editTimestamp`, quote kept) |
| `edit_max` | how many edits one message takes at most (0: no bound) | 0 | 10 |

## Writing an adapter

Implement `stroma_channels::Adapter` (`adapter.rs`): `platform`, `label`, `caps`, `run` (the transport: its events into
the common model, `model::Inbound`), `send`/`edit`/`delete`/`react`/`direct`, `members`, `is_admin`, `describe`, `leave`, and
what the sheet promises (`create_place`, `set_acl`, `move_place`, `archive_place`, `oauth_url`/`oauth_finish`,
`approve_join`, `answer`). Never send back what the account itself posted. Add its kind to the daemon's
`[[channels.accounts]] adapter`. The trunk is unchanged; `adapters/fake.rs` is a complete example (the CHANNELS series
drives it).

## Configuration

```toml
[channels]
agent = "@assistant:acme.example"   # one agent for every space (else [agents] node_agent)
agent_name = "agent"                # the word after @ that calls it
agent_commands = []                 # ["/glia"]
private_kind = "myspace"            # a person's own space: her private conversation goes there
prefix = "!"
language = "en"                     # en | fr: what the connector says when no word chose
unlinked = "guest"                  # guest | refuse
guest_role = "guest"
link_page = "https://app.acme.example/link/{token}"       # optional: the application's pages
connect_page = "https://app.acme.example/connect/{token}"
done_page = "https://app.acme.example/channels/done"      # where a sign-in ends: ?outcome=done|held|expired|failed
                                                          # &channel=..&call=..(held)&reason=..(failed)
secrets_key_file = "/run/secrets/channels_key"             # 64 hex; default: a key derived from [capabilities] secrets_key
link_private_only = false           # true: linking answered in a private conversation only (in a group: a word)
app_name = "Matrix"                 # {app} of the sentences: "your Acme account"
# language_account_data = "com.acme.preferences"   # once linked, the person's language, read in her account data
# language_key = "language"                          # its field
typing = true                       # "writing…" while the agent answers (where the service has it)
typing_max_secs = 120               # at most, whatever happens
read_receipts = true                # a read receipt for each message taken in (where the service has them)
private_mirror = true               # what a person writes in her own space of a channel from an app: back in private
asks = true                         # held calls put to linked people in private; buttons become « answer A, B or C »
# approvals_page = "https://app.acme.example/#/validate"   # where a call that needs her device is decided
answer_window_secs = 600            # a bare answer counts for the last question this long
# held_pointers = ["/glia/held"]    # content pointers naming a held call: such an agent's message is not repeated
# [channels.labels]                 # the action in words in the questions: "<action>.<fr|en>"
# "notion.write.fr" = "écrire dans Notion"

# [channels.private_space]          # at a linking, the person's own space of the account's private_kind
# parent_kind = "account"           # under her own node of this kind (made at the top when she has none); none: at the top
# parent_name = { fr = "Mon compte", en = "My account" }
# agent_role = "agent"              # the node's agent let in with this role where the parent's is present
# agent_permission = "contribute"   # what says the agent is present
# backfill = true                   # at start, people linked before get their own space of the channel (never a second)

# [channels.texts]                  # sentences replaced: <sentence>.<fr|en>
# "welcome_no_agent.en" = "Done. Your messages here go to {space}."

[[channels.accounts]]               # as many as needed: each is a "channel"
id = "discord"
adapter = "discord"
name = "Discord"
app_id = "1234567890"
bot_token_file = "/run/secrets/discord_bot"
client_secret_file = "/run/secrets/discord_oauth"         # the installation and identify
# hosts = ["1564994482838183997"]   # servers where the operator installed the bot himself: attached without an installation
# category = "stroma"               # a shared server: places made, moved and archived only in this category, nothing
#                                   # heard outside it (no other channel, no private message)
# slash_commands = "global"         # global | guilds (declared server by server, nothing global) | off
# test_person_prefix = "[test] "    # tests only: a webhook posting under this prefix is a person (see below)
# contact = { url = "https://discord.gg/abc" }   # any account: how people reach it in private, told to applications
# (a fake account, adapter = "fake", may play a service: platform = "signal" names its identities and guests after it)

[[channels.accounts]]
id = "signal"
adapter = "signal"
number = "+33100000000"
rpc = "signal-cli:7583"             # signal-cli -a <number> daemon --tcp 0.0.0.0:7583, its own container
# private_kind = "signal"           # any account: the kind of a person's own space for it (else [channels] private_kind)
# words = { "place.fr" = "groupe" } # any account: words of the sentences (identity, place), else the adapter's
```

The sign-in uses `[mcp.mas]`: MAS's static client needs the redirect URI `<public_url>/_stroma/channels/mas/callback`;
the Discord application, `<public_url>/_stroma/channels/oauth/callback`. The routes under `/_stroma/channels/` must reach
the daemon. signal-cli is GPL-3.0: a separate process the daemon talks to over a socket, never linked to it.

## Trying it with a real Discord server

What the fake adapter cannot show: Discord's own gateway, intents, permissions and rate limits. A test bot in a test
server is free; the bench's DISCORD-REAL series (bench/README.md) drives one.

1. At <https://discord.com/developers/applications>: a new application, its bot (private: `Public Bot` off), the
   privileged intents **Message Content** and **Server Members** on; copy the application's ID and the bot's token.
2. Invite it into the test server with `https://discord.com/oauth2/authorize?client_id=<app_id>&scope=bot+applications.commands&permissions=275683331153`
   (no Administrator: view and manage channels, manage roles for the overwrites of private channels, webhooks, send,
   history, reactions, threads).
3. Configure the account; a server you also use for other things wants it confined:

   ```toml
   [[channels.accounts]]
   id = "discord"
   adapter = "discord"
   app_id = "<app_id>"
   bot_token_file = "/run/secrets/discord_bot"
   hosts = ["<server_id>"]          # installed by you: no installation through Stroma needed
   category = "stroma-test"         # everything it makes stays there; it hears nothing elsewhere
   slash_commands = "guilds"        # its commands in that server only
   ```

4. Attach the server to an organisation (an owner, the right to manage it): `channel.attach_host {node, channel:
   "discord", host: "<server_id>"}` (no `proof`: the host is in `hosts`). Then `channel.create_place {node, channel:
   "discord"}` makes a private channel in the category, announced there and in the room.
5. With the application's **client secret** (`client_secret_file`) and the redirect
   `<public_url>/_stroma/channels/oauth/callback` added to the application's OAuth2 redirects, the real ways work too:
   `POST /_stroma/v1/channels/discord/install {node}` (the installation attaches the server and links whoever installs)
   and `POST /_stroma/v1/channels/discord/identity` (`Lier mon compte Discord`: a person links her account by Discord's
   sign-in, then MAS's).

Without a second Discord account, a person of the outside can be played by a webhook: with `test_person_prefix`, a
message of a webhook whose posting name starts with that prefix is a person's (the webhook's ID her ID). Any other
webhook, and the bot itself, are never read (no loop). Never set it in production: whoever may manage webhooks there
could speak as a person.

## For applications

An application shows the connectors with its own screens: `GET /channels` (each account with its sheet and its
`contact`: Signal's number and its signal.me link, or the account's `contact` of the configuration),
`GET /channels/hosts?node=` (the hosts attached to a space or above it: is a Discord server connected?),
`GET /channels/links?node=` and `GET /channels/links/{id}/invite` (a place's invitation link again, for who sees its
space: a Signal group's link, a week's Discord invitation), `GET /channels/link/{token}` (what its linking page says
before its button, which posts the form of `/_stroma/channels/link/{token}`), `GET`/`POST /channels/connect/{token}` (its
page of choice). With `done_page`, the end of a sign-in (MAS's way back, the service's way back) goes to the application
with its outcome instead of Stroma's raw page.

## Routes

`/_stroma/channels/link/{token}` (GET page, POST go), `/_stroma/channels/mas/callback`, `/_stroma/channels/connect/{token}`
(GET page, POST form), `/_stroma/channels/oauth/callback`; `/_stroma/v1/channels`, `/channels/links`, `/channels/links/{id}/invite`,
`/channels/hosts`, `/channels/link/{token}`, `/channels/identities`, `/channels/connect/{token}`, `/channels/{channel}/install`, `/channels/{channel}/identity` (see
[api.md](api.md)). A fake account adds `/_stroma/channels/fake/{account}/{inject,ops,caps,place,authorize}` behind its token
(tests only).

## Federation and encryption

Matrix IDs are full IDs of any homeserver; guests live on Stroma's server name from the configuration. A space of an
encrypted kind is never connected (the connector would read it). Nothing tests federation.
