#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""A person's own device, for the bench's series and a developer's (oz-stroma-07): what a model keeps for devices
(its device: list) asked through the API is held until the person confirms it from her device; a setup that gives
roles through the API (MODEL's tree, a developer's series) confirms its held calls here, from the person's verified
device (the encrypted client's mode device, requests-client.mjs): one structured approval.decide per call, in her
command room. Also sends structured requests themselves.

    decide(person, call_ids)  -> {call_id: answer}      approve each (one client run for all)
    send(person, requests)    -> [answer, ...]          [{"action": ..., "input": {...}}, ...]
    held_for_device(status, body) -> call_id or None    a 202 of the API waiting for the caller's own device

Command line (a developer's series running elsewhere, through ssh), one JSON line out:
    devices.py <user> decide <call_id>...      {"answers": {call_id: answer}}
    devices.py <user> send '<json list>'       {"answers": [answer, ...]}
    devices.py <user> key                      {"recovery_key": ...}: the recovery key of the person's identity (made
                                               and verified by the encrypted client first when it has none), for a
                                               client of the developer that signs in as her on a new device
    devices.py <localpart> newcomer            {"user", "password"}: an account of the authentication service without
                                               any identity yet (a client's first sign-in), made once
    devices.py <localpart> forget              {"forgotten": true}: a newcomer purged after its series (deactivated at the
                                               authentication service, its password dropped)
Runs on the server, as root, under the bench's lock (bench/run.sh). Test accounts only.
"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench as b  # noqa: E402
import graph as g  # noqa: E402
import requests as rq  # noqa: E402


def held_for_device(status, body):
    """The call ID of an API answer held until the caller confirms from her own device (DeviceGate of
    stroma-requests: 202, reason "... needs your own device ..."), else None."""
    if status == 202 and "needs your own device" in str((body or {}).get("reason", "")):
        return body.get("call_id")
    return None


def _drive(person, steps, reset=False):
    """Runs the person's device through the steps ({request: {action, input}}); the answers in order."""
    rq.node_client()
    _, room, _reply = rq.secure_room(person)
    if not room:
        raise RuntimeError("%s has no command center (the direct message with Stroma gave no link)" % person.user)
    g.accept(person, room)
    left = list(steps)
    answers = []

    def on_phase(name, data):
        if name != "step":
            return {}
        if "ready" not in data:
            answers.append(data.get("answer") if "answer" in data else {"error": data.get("error")})
        elif not data.get("ready"):
            return {"end": True}
        return left.pop(0) if left else {"end": True}

    rq.run_client({"mode": "device", "user": person.user, "rooms": {person.user: room}, "ns": g.NS,
                   "reset_identity": reset},
                  users=(person.user,), on_phase=on_phase)
    return answers


def send(person, requests):
    """Structured requests from the person's device; Stroma's answers (<ns>.response.v1), in order."""
    return _drive(person, [{"request": {"action": r["action"], "input": r.get("input", {})}} for r in requests])


def decide(person, call_ids, decision="approve"):
    """approval.decide from the person's device on each call; {call_id: answer}."""
    ids = [c for c in call_ids if c]
    if not ids:
        return {}
    answers = send(person, [{"action": "approval.decide", "input": {"call": c, "decision": decision}} for c in ids])
    out = dict(zip(ids, answers + [None] * (len(ids) - len(answers))))
    # The client may miss an answer Stroma sent (a late key, a gap of its sync): the call's state, from Stroma, says
    # whether the decision was made.
    for c in ids:
        if not approved(out[c]) and decision == "approve":
            s, h = person.api("GET", "/approvals/%s" % c)
            if s == 200 and h.get("state") == "done" and (h.get("decided_by") or "") == person.id:
                out[c] = {"status": "done", "output": {"decision": "approve", "state": "done"}, "from": "state",
                          "missed": out[c]}
    return out


def approved(answer):
    """A decision done and the call it approved run (the answer of approval.decide)."""
    a = answer or {}
    out = a.get("output") or {}
    return a.get("status") == "done" and out.get("decision", "approve") == "approve" and out.get("state", "done") == "done"


def recovery_key(person):
    """The recovery key the encrypted client keeps for the person's identity, after one empty run of her device: the
    run makes the identity when there is none, and makes it again when the kept key no longer opens her secret
    storage (another client replaced it), so the key given always works."""
    path = os.path.join(rq.STATE, "identities.json")

    def kept():
        try:
            return (json.load(open(path)).get(person.user) or {}).get("recoveryKey")
        except (OSError, ValueError):
            return None
    def kept_id():
        try:
            return (json.load(open(path)).get(person.user) or {}).get("keyId")
        except (OSError, ValueError):
            return None
    s, default = person.mx("GET", "/user/%s/account_data/m.secret_storage.default_key" % g.enc(person.id))
    # another client (the developer's) made the account's default key: a key kept here would not open it for that client
    stale = bool(kept_id()) and s == 200 and default.get("key") != kept_id()
    _drive(person, [], reset=stale)
    return kept()


def newcomer(local):
    """A test account of the authentication service with no identity yet (its password kept with the bench's)."""
    path = os.path.join(b.HOME, "state", "newcomers.json")
    try:
        known = json.load(open(path))
    except (OSError, ValueError):
        known = {}
    if local not in known:
        # hexadecimal: a password starting with "-" (1 in 64 of base64url's) is read by mas-cli as an option (exit 2)
        password = os.urandom(18).hex()
        b.dc("exec", "-T", "mas", "mas-cli", "manage", "register-user", "-c", "/config/config.yaml", "--yes",
             "--ignore-password-complexity", "--password", password, "--display-name", local.capitalize(), local)
        known[local] = password
        with open(path, "w") as f:
            json.dump(known, f)
        os.chmod(path, 0o600)
    return {"user": "@%s:%s" % (local, b.DOMAIN), "password": known[local]}


def forget(local):
    """A newcomer purged after use: deactivated at the authentication service (its sessions and the homeserver's
    account with it), its password and identity forgotten here."""
    try:
        b.dc("exec", "-T", "mas", "mas-cli", "manage", "lock-user", "-c", "/config/config.yaml", "--deactivate", local)
        locked = True
    except Exception as e:  # noqa: BLE001 - said in the answer, the rest goes on
        locked = "not locked: %s" % str(getattr(e, "stderr", "") or e)[-200:]
    path = os.path.join(b.HOME, "state", "newcomers.json")
    try:
        known = json.load(open(path))
    except (OSError, ValueError):
        known = {}
    known.pop(local, None)
    with open(path, "w") as f:
        json.dump(known, f)
    ids = os.path.join(rq.STATE, "identities.json")
    try:
        kept = json.load(open(ids))
        kept.pop(local, None)
        with open(ids, "w") as f:
            json.dump(kept, f)
    except (OSError, ValueError):
        pass
    return {"forgotten": True, "locked": locked}


def main(argv):
    if len(argv) < 2 or argv[1] not in ("decide", "send", "key", "newcomer", "forget"):
        print(__doc__)
        return 2
    if argv[1] == "newcomer":
        print(json.dumps(newcomer(argv[0])))
        return 0
    if argv[1] == "forget":
        print(json.dumps(forget(argv[0])))
        return 0
    person = g.Person(argv[0])
    if argv[1] == "key":
        print(json.dumps({"recovery_key": recovery_key(person)}))
        return 0
    out = decide(person, argv[2:]) if argv[1] == "decide" else send(person, json.loads(argv[2]))
    print(json.dumps({"answers": out}))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
