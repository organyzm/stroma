#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Checks the direction of dependencies between stroma-* crates.

stroma-graph depends on no other stroma-* crate; stroma-store only on stroma-graph
(design decision 3 of stroma-03). The other crates must respect the layering
graph <- store <- actions <- (matrix, api) <- (authz, requests, approval, capabilities, mcp) <- daemon <- cli: a crate never
depends on a crate of a higher layer (so neither stroma-graph nor stroma-store
depends on stroma-authz). Input: `cargo metadata --format-version 1 --no-deps`.
"""
import json
import subprocess
import sys

# Crates absent from this table are allowed any lower-layer crate; new crates
# (authz, requests, approval, capabilities, mcp) add themselves here.
ALLOWED = {
    "stroma-graph": set(),
    "stroma-store": {"stroma-graph"},
}
LAYER = {
    "stroma-graph": 0,
    "stroma-store": 1,
    "stroma-actions": 2,
    "stroma-matrix": 3,
    "stroma-api": 3,
    # Above matrix: one of its two outputs is room membership (MatrixApi).
    "stroma-authz": 4,
    # Requests from devices: a new entry of the write path, beside stroma-authz (neither knows the other).
    "stroma-requests": 4,
    # Human approval (06): the Gate and flows of held calls, on the ports of stroma-actions only (beside authz and
    # requests; the daemon gives it the model's rules, the access port and Stroma's device as notifier).
    "stroma-approval": 4,
    # Capabilities (07): HTTP executor, manifests, accounts, webhooks, on the ports of stroma-actions and the API's
    # sessions (bounded tokens); beside authz, requests and approval (the daemon turns manifest approvals into rules).
    "stroma-capabilities": 4,
    # Agents (10): the MCP server, delegations and their Gate, OAuth for MCP clients; on the ports of stroma-actions,
    # the store's transactions and the API (sessions, routes called in-process); beside the other layer-4 crates.
    "stroma-mcp": 4,
    # Channels (20): places of outside chat services linked to nodes; on the ports of stroma-actions, the store's
    # transactions and the API's sessions; beside the other layer-4 crates (the daemon gives it the Access port).
    "stroma-channels": 4,
    "stroma-daemon": 5,
    # Reads the daemon's configuration for `stroma authz compare`.
    "stroma-cli": 6,
}

meta = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
)
errors = []
for pkg in meta["packages"]:
    name = pkg["name"]
    internal = {d["name"] for d in pkg["dependencies"] if d["name"].startswith("stroma")}
    if name in ALLOWED and not internal <= ALLOWED[name]:
        errors.append(f"{name} must not depend on {sorted(internal - ALLOWED[name])}")
    if name not in LAYER:
        errors.append(f"{name} has no layer in ci/check-deps.py: add it")
        continue
    for dep in internal:
        if dep in LAYER and LAYER[dep] >= LAYER[name] and dep != name:
            errors.append(f"{name} (layer {LAYER[name]}) depends on {dep} (layer {LAYER[dep]})")
for e in errors:
    print("error:", e)
if errors:
    sys.exit(1)
print(f"ok: {len(meta['packages'])} crates, dependency direction respected")
