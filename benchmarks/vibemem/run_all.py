"""All targets × conditions × repetitions, conditions interleaved so that no condition gets the quiet hours.
Stops at the first run without an outcome (usage limit, outage): start it again to continue.
usage: run_all.py [--reps 3] [--conds off,v2,v3] [--jobs 3]"""
import argparse, concurrent.futures as cf, json, os, random, threading
from common import *
import agent

a = argparse.ArgumentParser(); a.add_argument("--reps", type=int, default=3); a.add_argument("--from-rep", type=int, default=0); a.add_argument("--conds", default="off,v2,v3"); a.add_argument("--jobs", type=int, default=3); a = a.parse_args()
gold = json.load(open(f"{ROOT}/gold.json"))
ts = [t["instance_id"] for t in targets() if gold.get(t["instance_id"], {}).get("ok")]
jobs = []
for rep in range(a.from_rep, a.reps):
    block = [(t, c, rep) for t in ts for c in a.conds.split(",")]
    random.Random(rep).shuffle(block)
    jobs += block
stop = threading.Event()
turn = __import__('threading').Lock()
def one(j):
    if stop.is_set():
        return
    if not os.path.exists(f"{ROOT}/runs/{agent.MODEL}/{j[1]}/{j[0]}/{j[2]}/result.json"):
        import time
        with turn: # one asks at a time, so starts are spread out too
            while (w := quiet()) and not stop.is_set(): time.sleep(w)
    try:
        r = agent.main(*j)
        print(json.dumps({k: r.get(k) for k in ("instance", "cond", "rep", "resolved", "same_as", "steps", "in", "out", "agent_s", "score_s", "usd_equivalent")}), flush=True)
    except BaseException as e:
        stop.set()
        print("STOPPED:", str(e)[:600], flush=True)
print(len(jobs), "runs on", len(ts), "targets", flush=True)
with cf.ThreadPoolExecutor(a.jobs) as ex:
    list(ex.map(one, jobs))
