#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""A developer's capabilities on the bench (bench/run.sh --overlay): config/capabilities.toml of the overlay, rendered
like the daemon's template (${NAME} replaced), lists the capability services the overlay brings (their containers are
in the overlay's compose.overlay.yaml):

    [[capability]]
    manifest = "organyzm/capabilities/memory/capability.toml"   # relative to bench/ of the deployed copy
    url = "http://oz-cap-memory:8090"                            # where the daemon calls it (bench network)
    public_url = "https://..."                                   # optional: where browsers reach its widget
    [capability.oauth]                                           # optional: a manifest with [oauth] (account = "user")
    authorize_url = "https://..."                                # where browsers are sent to consent
    token_url = "http://..."                                     # where the daemon exchanges the code
    client_id = "..."

For each one, named by its manifest's `name`: a signing secret (CAPABILITY_<NAME>_SIGNING in the bench's secrets,
generated once), its copy for the daemon (<run>/stroma/capability_<name>_signing) and for the service
(<run>/capabilities/<name>/signing_secret, mounted read-only by the overlay's compose file), the manifest installed as
<run>/stroma/capabilities/<name>.toml, and its [[capabilities.services]] entry in the daemon's configuration. With
[capability.oauth], an OAuth client secret too (CAPABILITY_<NAME>_OAUTH, generated once): the daemon's copy
<run>/stroma/capability_<name>_oauth and the provider's <run>/capabilities/<name>/oauth_client_secret (a fake provider of
the overlay mounts it), and the entry's [capabilities.services.oauth]. A capability of the bench with the same name
(e.g. mail, the send-email example) gives way: its entry is removed.

Usage: overlay_capabilities.py <rendered capabilities.toml> <bench dir> <run dir> <secrets file> <daemon stroma.toml>
Prints the names installed, one per line.
"""
import os
import re
import secrets
import sys
import tomllib

NAME = re.compile(r"^[a-z][a-z0-9_-]{0,39}$")
DAEMON_GID = 10001


def write(path, text, mode, uid=0, gid=0):
    tmp = path + ".tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        fh.write(text)
    os.chown(tmp, uid, gid)
    os.chmod(tmp, mode)
    os.replace(tmp, path)


def signing_secret(secrets_file, name, what="SIGNING"):
    key = "CAPABILITY_%s_%s" % (re.sub(r"[^A-Z0-9]", "_", name.upper()), what)
    lines = open(secrets_file, encoding="utf-8").read().splitlines() if os.path.exists(secrets_file) else []
    for line in lines:
        if line.startswith(key + "=") and len(line) > len(key) + 1:
            return line.split("=", 1)[1]
    value = secrets.token_hex(32)
    lines = [ln for ln in lines if not ln.startswith(key + "=")] + ["%s=%s" % (key, value)]
    write(secrets_file, "\n".join(lines) + "\n", 0o600)
    return value


def drop_services(text, manifests):
    """The daemon's configuration without the [[capabilities.services]] entries (and their sub-tables) whose manifest
    is one of `manifests`."""
    out, block, keep = [], [], True

    def flush():
        if block and keep:
            out.extend(block)

    in_service = False
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("["):
            if s.startswith("[[capabilities.services]]"):
                if in_service:
                    flush()
                in_service, block, keep = True, [line], True
                continue
            if in_service and s.startswith("[capabilities.services."):
                block.append(line)
                continue
            if in_service:
                flush()
                in_service, block = False, []
        if in_service:
            block.append(line)
            m = re.match(r'^\s*manifest\s*=\s*"([^"]+)"', line)
            if m and m.group(1) in manifests:
                keep = False
        else:
            out.append(line)
    if in_service:
        flush()
    return "\n".join(out) + "\n"


def main():
    listing, bench, run, secrets_file, daemon_toml = sys.argv[1:6]
    entries = tomllib.load(open(listing, "rb")).get("capability") or []
    os.makedirs(os.path.join(run, "capabilities"), mode=0o700, exist_ok=True)
    os.makedirs(os.path.join(run, "stroma", "capabilities"), mode=0o750, exist_ok=True)
    blocks, installed = [], []
    for e in entries:
        manifest = os.path.normpath(os.path.join(bench, e["manifest"]))
        if not manifest.startswith(os.path.abspath(bench) + os.sep):
            sys.exit("capabilities.toml: %s is outside bench/" % e["manifest"])
        name = tomllib.load(open(manifest, "rb")).get("name", "")
        if not NAME.match(name):
            sys.exit("capabilities.toml: %s has no usable name (%r)" % (e["manifest"], name))
        secret = signing_secret(secrets_file, name)
        write(os.path.join(run, "stroma", "capability_%s_signing" % name), secret, 0o640, 0, DAEMON_GID)
        own = os.path.join(run, "capabilities", name)
        os.makedirs(own, mode=0o700, exist_ok=True)
        write(os.path.join(own, "signing_secret"), secret, 0o600)
        write(os.path.join(run, "stroma", "capabilities", "%s.toml" % name), open(manifest, encoding="utf-8").read(),
              0o640, 0, DAEMON_GID)
        block = ["", "# A developer's capability (overlay: %s)." % e["manifest"], "[[capabilities.services]]",
                 'manifest = "/config/capabilities/%s.toml"' % name, 'url = "%s"' % e["url"],
                 'signing_secret_file = "/config/capability_%s_signing"' % name]
        if e.get("public_url"):
            block.append('public_url = "%s"' % e["public_url"])
        oauth = e.get("oauth")
        if oauth:
            client = signing_secret(secrets_file, name, "OAUTH")
            write(os.path.join(run, "stroma", "capability_%s_oauth" % name), client, 0o640, 0, DAEMON_GID)
            write(os.path.join(own, "oauth_client_secret"), client, 0o600)
            block += ["[capabilities.services.oauth]", 'authorize_url = "%s"' % oauth["authorize_url"],
                      'token_url = "%s"' % oauth["token_url"], 'client_id = "%s"' % oauth["client_id"],
                      'client_secret_file = "/config/capability_%s_oauth"' % name]
        blocks.append("\n".join(block))
        installed.append(name)
    text = drop_services(open(daemon_toml, encoding="utf-8").read(),
                         {"/config/capabilities/%s.toml" % n for n in installed})
    st = os.stat(daemon_toml)
    write(daemon_toml, text.rstrip("\n") + "\n" + "\n".join(blocks) + "\n", st.st_mode & 0o777, st.st_uid, st.st_gid)
    for n in installed:
        print(n)


if __name__ == "__main__":
    main()
