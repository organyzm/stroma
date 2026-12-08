import json, sys, time
sys.path.insert(0, "/tmp/oz00"); sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b
from h1 import P, enc, out, ME
st = json.load(open("/opt/oz-stroma-bench/state/oz00-h2.json"))
alice = P("alice")
dm = b.sql("SELECT room_id FROM command_rooms WHERE user_id=%s ORDER BY created_at DESC LIMIT 1" % b.q(alice.id))
out("ALICE plain DM", dm)
out("CLEAR DM !visibility (device-only action, Alice owner)", alice.ask(dm, "!visibility %s private" % st["web"], timeout=40))
out("CLEAR DM !new project (ordinary action)", alice.ask(dm, "!new project EssaiClair under %s" % st["web"], timeout=40))
out("REQUEST_LOG last", b.sql("SELECT user_id, action, status, code FROM request_log ORDER BY created_at DESC LIMIT 6"))
out("CALLS last", b.sql("SELECT action, status, left(coalesce(error::text,''),120) FROM action_calls ORDER BY created_at DESC LIMIT 4") if False else "")
