#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Render a bench template: replace every ${NAME} with the environment value; fail on a missing one.

Usage: render.py <template> <output> <mode-octal> <uid> <gid>
"""
import os
import re
import sys

src, out, mode, uid, gid = sys.argv[1], sys.argv[2], int(sys.argv[3], 8), int(sys.argv[4]), int(sys.argv[5])
text = open(src, encoding="utf-8").read()
PATTERN = re.compile(r"\$\{([A-Z0-9_]+)\}")
missing = sorted({m for m in PATTERN.findall(text) if not os.environ.get(m)})
if missing:
    sys.exit("render %s: missing value(s): %s" % (src, ", ".join(missing)))
text = PATTERN.sub(lambda m: os.environ[m.group(1)], text)
tmp = out + ".tmp"
fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
with os.fdopen(fd, "w", encoding="utf-8") as fh:
    fh.write(text)
os.chown(tmp, uid, gid)
os.chmod(tmp, mode)
os.replace(tmp, out)
