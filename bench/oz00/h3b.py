import sys
sys.path.insert(0, "/tmp/oz00"); sys.path.insert(0, "/opt/oz-stroma-bench/src/bench/series")
import bench as b
from h3 import syn
rooms = b.sql("SELECT n.room_id FROM nodes n WHERE n.key='w43ry9' OR n.key IN (SELECT child FROM edges WHERE parent='w43ry9') OR n.key IN (SELECT child FROM edges WHERE parent IN (SELECT child FROM edges WHERE parent='w43ry9'))").split()
lst = ",".join(b.q(r) for r in rooms)
print("ROOMS", len(rooms))
print("ALICE", syn("SELECT membership, count(*) FROM local_current_membership WHERE user_id='@alice:%s' AND room_id IN (%s) GROUP BY 1" % (b.DOMAIN, lst)).replace("\n", " "))
print("MEMBERS per room (joined, avg)", syn("SELECT round(avg(c),1) FROM (SELECT count(*) c FROM local_current_membership WHERE membership='join' AND room_id IN (%s) GROUP BY room_id) x" % lst))
