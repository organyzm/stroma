# send-email: a capability in plain Python

`mail.send` sends an e-mail from a shared mailbox. It is an HTTP service ([`server.py`](server.py), Python standard
library only) and a manifest ([`capability.toml`](capability.toml)); Stroma does the rest: checks the call against the
model, holds it until someone who holds `manage` approves (`approval = { by = "manage" }`), then calls the service,
signed, with the space's account.

## Run it

```bash
STROMA_SIGNING_SECRET_FILE=/run/secrets/mail_signing STATE_DIR=/var/lib/send-email PORT=8090 python3 server.py
```

```toml
# stroma.toml
[capabilities]
secrets_key_file = "/run/secrets/stroma_capabilities_key"    # 64 hex characters: seals the accounts

[[capabilities.services]]
manifest = "/etc/stroma/capabilities/send-email/capability.toml"
url = "http://send-email:8090"
signing_secret_file = "/run/secrets/mail_signing"           # the same secret as the service's
```

## Use it

An owner enables it on a space with the mailbox (through the API: secrets never go in a Matrix message):

```bash
curl -X POST $STROMA/_stroma/v0/actions/capability.enable -H "Authorization: Bearer $TOKEN" -d '{
  "node": "dupont~k3x9a2", "capability": "mail",
  "settings": {"from": "studio@acme.example"},
  "account": {"smtp_url": "smtp://studio:password@mail.acme.example:587"}}'
```

A member asks, in their command room with Stroma:

```
!mail.send node=dupont~k3x9a2 to=contact@bakery.fr subject="Your homepage" text="First draft is ready."
```

The call waits; the owners are asked in their encrypted command room; one replies `approve`; the e-mail leaves, once.

## Its widget

`[widget]` in the manifest gives it a screen in the rooms of the spaces where it is enabled ([widgets](../../../docs/widgets.md)):
`server.py` serves `widget/` at `/widget/` when `STROMA_API_URL` names the Stroma it talks to (e.g.
`https://stroma.acme.example/_stroma/v0`), and Stroma's configuration says where browsers reach it:

```toml
[[capabilities.services]]
manifest = "/etc/stroma/capabilities/send-email/capability.toml"
url = "http://send-email:8090"
signing_secret_file = "/run/secrets/mail_signing"
public_url = "https://mail.acme.example"     # publish /widget/ only; the actions stay private
```

Members get the form (their sends wait for an owner), guests a read-only view with **Request access**, people without a
role nothing; owners also set the space's mailbox there, through the API (write-only).

## What it shows

- **Signature**: `Stroma-Signature: t=…,v1=…` (HMAC-SHA256 of `"<t>." + body`), checked before anything else; a
  changed body or an old timestamp is refused (401).
- **Idempotence**: `call_id` (also `Stroma-Call-Id`, `Idempotency-Key`) is the same on every retry and after an
  approval; the service keeps the calls it did and answers a replay with the first result.
- **Secrets**: `account.smtp_url` arrives only in the call; the service never logs it; Stroma never shows it again.
