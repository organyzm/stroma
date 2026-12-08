import json, sys, time
sys.path.insert(0, "/tmp/oz00"); sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b
from h1 import P, enc, out
st = json.load(open("/opt/oz-stroma-bench/state/oz00-h1.json"))
alice = P("alice"); carla = "@carla:" + b.DOMAIN
out("INVITE carla (no role) by alice in disc, origin created", alice.mx("POST", "/rooms/%s/invite" % enc(st["disc"]), {"user_id": carla})[0])
time.sleep(6)
m = alice.mx("GET", "/rooms/%s/state/m.room.member/%s" % (enc(st["disc"]), enc(carla)))[1]
out("CARLA membership", m)
