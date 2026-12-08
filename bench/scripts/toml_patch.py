#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Lay a patch over a rendered TOML file: for each [table] of the patch, each `key = value` line replaces the line of
that key in the same table of the target (or is added at the end of the table); a table the target lacks is added at
the end. Values stay as written (one line each). Enough for a developer's bench overlay
(config/stroma.patch.toml: e.g. [approval] identity = "tofu"), not a TOML editor: arrays of tables ([[...]]) and values
over several lines are refused in the patch, and a key whose current value spans several lines is refused too.

Usage: toml_patch.py <target> <patch>   (the target is rewritten in place, mode and owner kept)
"""
import os
import re
import sys

HEADER = re.compile(r"^\s*\[([^\[\]]+)\]\s*(#.*)?$")
ANY_HEADER = re.compile(r"^\s*\[")
KEY = re.compile(r"^\s*([A-Za-z0-9_.\"-]+)\s*=")


def parse_patch(text):
    tables, current = [], None
    for n, line in enumerate(text.splitlines(), 1):
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        if s.startswith("[["):
            sys.exit("patch line %d: arrays of tables are not supported" % n)
        m = HEADER.match(line)
        if m:
            current = (m.group(1).strip(), [])
            tables.append(current)
            continue
        k = KEY.match(line)
        if not k or current is None:
            sys.exit("patch line %d: expected [table] or key = value under a table: %r" % (n, line))
        value = line.split("=", 1)[1].strip()
        if value.count("[") != value.count("]") or value.count("{") != value.count("}"):
            sys.exit("patch line %d: a value on one line only" % n)
        current[1].append((k.group(1), line.rstrip()))
    return tables


def table_span(lines, name):
    """(start, end) of the table's body (after its header, up to the next header), or None."""
    for i, line in enumerate(lines):
        m = HEADER.match(line)
        if m and m.group(1).strip() == name and not line.strip().startswith("[["):
            end = len(lines)
            for j in range(i + 1, len(lines)):
                if ANY_HEADER.match(lines[j]):
                    end = j
                    break
            return i + 1, end
    return None


def apply(target_text, tables):
    lines = target_text.splitlines()
    for name, entries in tables:
        span = table_span(lines, name)
        if span is None:
            lines += ["", "[%s]" % name] + [l for _, l in entries]
            continue
        for key, new in entries:
            start, end = table_span(lines, name)
            hit = None
            for i in range(start, end):
                k = KEY.match(lines[i])
                if k and k.group(1) == key:
                    hit = i
                    break
            if hit is not None:
                old = lines[hit].split("=", 1)[1]
                if old.count("[") != old.count("]") or old.count("{") != old.count("}"):
                    sys.exit("[%s] %s: the current value spans several lines" % (name, key))
                lines[hit] = new
            else:
                last = end
                while last > start and not lines[last - 1].strip():
                    last -= 1
                lines.insert(last, new)
    return "\n".join(lines) + "\n"


def main():
    target, patch = sys.argv[1], sys.argv[2]
    tables = parse_patch(open(patch, encoding="utf-8").read())
    text = apply(open(target, encoding="utf-8").read(), tables)
    st = os.stat(target)
    tmp = target + ".tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        fh.write(text)
    os.chown(tmp, st.st_uid, st.st_gid)
    os.chmod(tmp, st.st_mode & 0o7777)
    os.replace(tmp, target)
    print("patched %s with %s (%d table(s))" % (target, patch, len(tables)))


if __name__ == "__main__":
    main()
