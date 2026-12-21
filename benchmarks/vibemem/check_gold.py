"""Which targets can be scored here at all? The reference patch must pass, an empty change must not.
Runs once before any agent run; targets that fail are left out for every condition and listed."""
import json, os, sys, time
from common import *
os.makedirs(f"{ROOT}/tmp", exist_ok=True)
f = f"{ROOT}/gold.json"
res = json.load(open(f)) if os.path.exists(f) else {}
only = set(sys.argv[1:])
for t in targets():
    i = t["instance_id"]
    if i in res or (only and i not in only) or sh("docker", "image", "inspect", t["image_name"]).returncode:
        continue
    a = time.time()
    ok, why = score(t, t["patch"])
    res[i] = {"ok": ok, "why": why, "seconds": round(time.time() - a)}
    json.dump(res, open(f, "w"), indent=1)
    print(i, res[i], flush=True)
