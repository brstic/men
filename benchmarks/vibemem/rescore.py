"""Scores again every saved patch that carried files the image already had before the agent started.

Until 2026-12-22 the whole difference from the commit was scored, left-over files of the image included
(a Go archive, lock files). Such a patch cannot be applied, so nothing the agent wrote was ever tested.
The rule is the same for every condition: drop only what is byte for byte the same in the untouched image.
The first score stays in result.first.json. usage: rescore.py [--jobs 3] [--list]"""
import argparse, concurrent.futures as cf, glob, json, os, shutil
from common import *

a = argparse.ArgumentParser(); a.add_argument("--jobs", type=int, default=3); a.add_argument("--list", action="store_true"); a = a.parse_args()
T = {t["instance_id"]: t for t in targets()}
todo = []
for f in sorted(glob.glob(f"{ROOT}/runs/*/*/*/*/patch.diff")):
    d = os.path.dirname(f); t = T[d.split("/")[-2]]
    if not os.path.exists(f"{d}/result.json"): continue
    raw = open(f, errors="replace").read(); own = own_changes(t, raw)
    if len(sections(own)) != len(sections(raw)): todo.append((d, t, own, [x.split(" b/")[0][13:] for x in sections(raw) if x not in own]))
print(len(todo), "to score again", flush=True)
def one(x):
    d, t, own, dropped = x
    r = json.load(open(f"{d}/result.json"))
    if "dropped" in r: return
    ok, why = score(t, own)
    if not os.path.exists(f"{d}/result.first.json"): shutil.copy(f"{d}/result.json", f"{d}/result.first.json")
    r.update(resolved=ok, why=why[-500:], dropped=dropped)
    json.dump(r, open(f"{d}/result.json", "w"), indent=1)
    print("/".join(d.split("/")[-3:]), ok, dropped, why[:160].replace("\n", " "), flush=True)
if a.list:
    for d, t, own, dropped in todo: print("/".join(d.split("/")[-3:]), dropped, "left:", [x.split(" b/")[0][13:] for x in sections(own)])
else:
    with cf.ThreadPoolExecutor(a.jobs) as ex: list(ex.map(one, todo))
