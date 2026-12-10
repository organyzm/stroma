#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""BENCH series of the Stroma test bench. Runs on the server, as root (reads the bench secrets), through
bench/run.sh (which holds the bench lock). Standard library only.

  H  health: Synapse, MAS, Element, OpenFGA, Mailpit (through Traefik or the loopback), the daemon (live, ready)
  R  registration: Synapse loaded the file written by `stroma register`; the homeserver reaches the daemon
     (appservice ping); @stroma cannot act as a person (no masquerade)
  A  accounts: Alice, Bob, Carla, Dan and Eve sign in
  T  transaction received: Alice creates a room and invites @stroma -> the invite is recorded in Postgres and
     logged by the daemon
  I  idempotent replay: the same transaction sent twice writes once; an event seen in another transaction is
     not written twice; a wrong homeserver token is refused; the daemon cut while rooms are created, then back
     -> the homeserver's retried transactions are recorded, each event once, each logged once

Prints one line per check and a summary; exit 0 only when every check passes. Result in
<STROMA_BENCH_HOME>/state/bench-last.json.
"""
import json
import os
import secrets
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
BENCH = os.path.dirname(HERE)


def env_file(path):
    out = {}
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line and not line.startswith("#") and "=" in line:
                k, v = line.split("=", 1)
                out[k] = v
    return out


CONF = env_file(os.path.join(BENCH, "bench.conf"))
HOME = CONF["STROMA_BENCH_HOME"]
SECRETS = env_file(os.path.join(HOME, "secrets", "bench.env"))


def password(user):
    """The password of a test account: the bench's (bench.env), else a newcomer's (devices.py newcomer, kept in
    state/newcomers.json), so that a developer's series may run a newcomer's device too."""
    if "PASSWORD_" + user.upper() in SECRETS:
        return SECRETS["PASSWORD_" + user.upper()]
    try:
        with open(os.path.join(HOME, "state", "newcomers.json"), encoding="utf-8") as fh:
            return json.load(fh).get(user, "")
    except (OSError, ValueError):
        return ""
DOMAIN = CONF["STROMA_BENCH_DOMAIN"]
HS = "https://matrix." + DOMAIN
DAEMON = "http://127.0.0.1:" + CONF["STROMA_DAEMON_LOCAL_PORT"]
# Stroma's account: @stroma, or the conf's STROMA_SENDER (oz-stroma.conf: @organyzm, a MAS account, as in production).
SENDER = CONF.get("STROMA_SENDER") or "stroma"
STROMA = "@%s:%s" % (SENDER, DOMAIN)
DEVICE = "@%s_device:%s" % (SENDER, DOMAIN)
ACCOUNTS = [("alice", "Alice"), ("bob", "Bob"), ("carla", "Carla"), ("dan", "Dan"), ("eve", "Eve")]
RUN_ID = secrets.token_hex(4)

results = []


def check(code, label, ok, detail=""):
    results.append({"code": code, "label": label, "ok": bool(ok), "detail": detail if not ok else ""})
    print("%s %-3s %s%s" % ("ok  " if ok else "KO  ", code, label, (" -- " + str(detail)[:300]) if detail and not ok else ""),
          flush=True)
    return ok


def http(method, url, body=None, token=None, timeout=20):
    data = None if body is None else json.dumps(body).encode()
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as res:
            text, status = res.read(), res.status
    except urllib.error.HTTPError as err:
        text, status = err.read(), err.code
    except (urllib.error.URLError, OSError) as err:
        return 0, {"error": str(err)}
    try:
        value = json.loads(text or b"null")
    except ValueError:
        value = {"text": text[:200].decode("utf-8", "replace")}
    return status, value if isinstance(value, dict) else {"value": value}


def dc(*args):
    files = ["-f", os.path.join(BENCH, "compose.yaml")]
    if os.path.exists(os.path.join(BENCH, "compose.overlay.yaml")):   # a developer's overlay services
        files += ["-f", os.path.join(BENCH, "compose.overlay.yaml")]
    cmd = ["docker", "compose", "--project-directory", BENCH, *files, "--env-file", os.path.join(BENCH, "bench.conf"), *args]
    return subprocess.run(cmd, check=True, capture_output=True, text=True, timeout=180)


def sql(query):
    out = dc("exec", "-T", "postgres", "psql", "-U", "bench", "-d", "stroma", "-At", "-v", "ON_ERROR_STOP=1", "-c", query)
    return out.stdout.strip()


def q(text):
    return "'" + text.replace("'", "''") + "'"


def log_lines(predicate, since="15m"):
    found = []
    for line in dc("logs", "--no-color", "--no-log-prefix", "--since", since, "stroma").stdout.splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        fields = entry.get("fields", {}) if isinstance(entry, dict) else {}
        if predicate(fields):
            found.append(fields)
    return found


def wait_for(fn, timeout, step=2.0):
    end = time.time() + timeout
    while True:
        value = fn()
        if value or time.time() > end:
            return value
        time.sleep(step)


def invites_recorded(room_id):
    # Only the invite: since stroma-03, @stroma then joins by itself (its own join is recorded too).
    return sql("SELECT count(*) FROM appservice_event WHERE room_id = %s AND event_type = 'm.room.member' AND state_key = %s "
               "AND event->'content'->>'membership' = 'invite'" % (q(room_id), q(STROMA)))


def create_room_with_stroma(token, name):
    status, body = http("POST", HS + "/_matrix/client/v3/createRoom",
                        {"name": name, "preset": "private_chat", "invite": [STROMA]}, token=token)
    return body.get("room_id") if status == 200 else None


def main():
    # H: health
    s, b = http("GET", HS + "/_matrix/client/versions")
    check("H1", "Synapse answers through Traefik", s == 200 and "versions" in b, (s, b))
    s, _ = http("GET", "https://auth.%s/health" % DOMAIN)
    check("H2", "MAS answers through Traefik", s == 200, s)
    s, b = http("GET", HS + "/_matrix/client/v1/auth_metadata")
    check("H3", "Synapse delegates sign-in to MAS", s == 200 and b.get("issuer") == "https://auth.%s/" % DOMAIN, (s, b))
    s, b = http("GET", "https://element.%s/config.json" % DOMAIN)
    check("H4", "Element serves the bench configuration",
          s == 200 and b.get("default_server_config", {}).get("m.homeserver", {}).get("server_name") == DOMAIN, s)
    s, b = http("GET", "http://127.0.0.1:%s/healthz" % CONF["STROMA_OPENFGA_LOCAL_PORT"])
    check("H5", "OpenFGA serves", s == 200 and b.get("status") == "SERVING", (s, b))
    s, _ = http("GET", "http://127.0.0.1:%s/readyz" % CONF["STROMA_MAILPIT_LOCAL_PORT"])
    check("H6", "Mailpit is ready", s == 200, s)
    s, b = http("GET", DAEMON + "/healthz")
    check("H7", "stroma-daemon is live", s == 200 and b.get("status") == "ok", (s, b))
    s, b = http("GET", DAEMON + "/readyz")
    check("H8", "stroma-daemon reaches Postgres", s == 200 and b.get("database") == "ok", (s, b))

    # R: registration
    as_token, hs_token = SECRETS["STROMA_AS_TOKEN"], SECRETS["STROMA_HS_TOKEN"]
    s, b = http("GET", HS + "/_matrix/client/v3/account/whoami", token=as_token)
    check("R1", "Synapse loaded the registration (as_token is %s)" % STROMA, s == 200 and b.get("user_id") == STROMA, (s, b))
    ping_id = "bench-ping-" + RUN_ID
    s, b = http("POST", HS + "/_matrix/client/v1/appservice/stroma/ping", {"transaction_id": ping_id}, token=as_token)
    pinged = wait_for(lambda: log_lines(lambda f: f.get("ping_id") == ping_id, "5m"), 10, 1)
    check("R2", "the homeserver reaches the daemon (ping, hs_token accepted)", s == 200 and pinged, (s, b))
    s, b = http("GET", HS + "/_matrix/client/v3/account/whoami?user_id=" + urllib.parse.quote("@alice:" + DOMAIN),
                token=as_token)
    check("R3", "@stroma cannot act as Alice (no masquerade of people)", s == 403, (s, b))
    reg = open(os.path.join(HOME, "run", "synapse", "stroma-registration.yaml"), encoding="utf-8").read()
    check("R4", "registration written by stroma register: exclusive @%s namespace only, no rooms or aliases" % SENDER,
          "exclusive: true" in reg and "exclusive: false" not in reg and "aliases: []" in reg and "rooms: []" in reg
          and ("^@(%s|%s_.*):" % (SENDER, SENDER)) in reg)

    # A: accounts
    tokens = {}
    for i, (user, name) in enumerate(ACCOUNTS, 1):
        s, b = http("POST", HS + "/_matrix/client/v3/login", {
            "type": "m.login.password", "identifier": {"type": "m.id.user", "user": user},
            "password": SECRETS["PASSWORD_" + user.upper()], "initial_device_display_name": "stroma bench"})
        ok = s == 200 and b.get("user_id") == "@%s:%s" % (user, DOMAIN)
        if ok:
            tokens[user] = b["access_token"]
        check("A%d" % i, "%s signs in" % name, ok, (s, b))
    alice = tokens.get("alice")

    try:
        # T: a room created by Alice with @stroma invited
        room = create_room_with_stroma(alice, "bench %s" % RUN_ID) if alice else None
        check("T1", "Alice creates a room and invites @stroma", room, "no room")
        recorded = wait_for(lambda: invites_recorded(room) == "1", 30, 1) if room else False
        check("T2", "the invite reaches the daemon and is recorded in Postgres", recorded)
        logged = log_lines(lambda f: f.get("room_id") == room and f.get("event_type") == "m.room.member"
                           and f.get("sender") != STROMA) if room else []
        check("T3", "the daemon logs the event (one structured line)", len(logged) == 1, "%d lines" % len(logged))

        # I: idempotent replay, sent by hand with the homeserver token
        txn, event = "bench-%s-a" % RUN_ID, "$bench-%s" % RUN_ID
        body = {"events": [{"event_id": event, "room_id": "!bench-%s:%s" % (RUN_ID, DOMAIN), "type": "m.room.name",
                            "sender": "@alice:" + DOMAIN, "state_key": "", "content": {"name": "bench"}}]}
        url = DAEMON + "/_matrix/app/v1/transactions/"
        first = http("PUT", url + txn, body, token=hs_token)[0]
        second = http("PUT", url + txn, body, token=hs_token)[0]
        counts = sql("SELECT (SELECT count(*) FROM appservice_txn WHERE txn_id = %s) || '/' || "
                     "(SELECT count(*) FROM appservice_event WHERE event_id = %s)" % (q(txn), q(event)))
        dup = wait_for(lambda: log_lines(lambda f: f.get("txn_id") == txn and f.get("duplicate_txn") is True, "5m"), 5, 1)
        check("I1", "a transaction sent twice: 200 twice, written once, logged as a duplicate",
              first == 200 and second == 200 and counts == "1/1" and len(dup or []) == 1,
              "%s %s %s dup=%d" % (first, second, counts, len(dup or [])))
        third = http("PUT", url + "bench-%s-b" % RUN_ID, body, token=hs_token)[0]
        counts = sql("SELECT count(*) FROM appservice_event WHERE event_id = %s" % q(event))
        check("I2", "an event seen in another transaction is not written twice", third == 200 and counts == "1",
              "%s %s" % (third, counts))
        wrong = http("PUT", url + "bench-%s-c" % RUN_ID, body, token="not-the-hs-token")[0]
        none = http("PUT", url + "bench-%s-c" % RUN_ID, body)[0]
        check("I3", "a wrong or missing homeserver token is refused (403, 401)", wrong == 403 and none == 401,
              "%s %s" % (wrong, none))
        sql("DELETE FROM appservice_event WHERE txn_id LIKE %s; DELETE FROM appservice_txn WHERE txn_id LIKE %s"
            % (q("bench-%s-%%" % RUN_ID), q("bench-%s-%%" % RUN_ID)))

        # I: the daemon cut, then back: the homeserver's retries, recorded without duplicates
        dc("stop", "--timeout", "10", "stroma")
        try:
            cut = [create_room_with_stroma(alice, "bench %s cut %d" % (RUN_ID, i)) for i in (1, 2)] if alice else []
            time.sleep(3)
            nothing_yet = len(cut) == 2 and all(r and invites_recorded(r) == "0" for r in cut)
        finally:
            dc("start", "stroma")
        check("I4", "daemon cut: two rooms created with @stroma invited, nothing recorded meanwhile", nothing_yet)
        back = wait_for(lambda: all(invites_recorded(r) == "1" for r in cut), 300, 3) if nothing_yet else False
        check("I5", "daemon back: the homeserver's retried transactions are recorded, each invite once", back)
        per_event = [len(log_lines(lambda f, r=r: f.get("room_id") == r and f.get("event_type") == "m.room.member"
                                   and f.get("sender") != STROMA)) for r in cut if r]
        errors = log_lines(lambda f: "not recorded" in str(f.get("message", "")))
        check("I6", "each retried event logged once, no recording error", per_event == [1, 1] and not errors,
              "%s errors=%d" % (per_event, len(errors)))
    finally:
        for token in tokens.values():
            http("POST", HS + "/_matrix/client/v3/logout", {}, token=token)

    passed = sum(1 for r in results if r["ok"])
    summary = {"series": "BENCH", "run": RUN_ID, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
               "passed": passed, "total": len(results), "results": results}
    os.makedirs(os.path.join(HOME, "state"), exist_ok=True)
    with open(os.path.join(HOME, "state", "bench-last.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("BENCH: %d/%d ok (run %s)" % (passed, len(results), RUN_ID))
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
