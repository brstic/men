"""Choose the similarity threshold for "a similar request was handled before" WITHOUT the 20 targets:
every past request is looked up among the ones before it in the same repository, and the files that
suggestion names are compared with the files that request really changed."""
import json, os, re, sys, concurrent.futures as cf
from common import *
MEN = os.environ.get("VMB_MEN", "/Volumes/WORK/MEN/engine/target/quick/men")

def one(t):
    b = f"{ROOT}/stores/{t['instance_id']}"
    es = [json.loads(l) for l in open(f"{b}/episodes.jsonl")]
    env = dict(os.environ, MEN_HOME=f"{b}/home", MEN_VAULT_KEYSTORE="off", MEN_NO_BACKGROUND="1")
    order = {f"imported:{e['id']}": n for n, e in enumerate(es)}
    truth = [set(re.findall(r"^\+\+\+ b/(\S+)", e["diff"], re.M)) for e in es]
    rows = []
    for n, e in enumerate(es[1:], 1):
        if not truth[n]: continue
        r = sh(MEN, "replay", "--candidates", e["ask"][:6000], cwd=f"{b}/repo", env=env)
        c = [json.loads(l) for l in r.stdout.splitlines()]
        c = [x for x in c if order.get(x["session"], 99) < n and x["useful"]]
        if c:
            g = set(c[0]["changed"])
            rows.append((c[0]["cos"], len(g & truth[n]), len(g), len(truth[n]), c[0]["cos"] - (c[1]["cos"] if len(c) > 1 else 0)))
        else:
            rows.append((0, 0, 0, len(truth[n]), 0))
    # chance level: how often any two requests of this repository touch the same file
    pairs = [bool(a & b) for i, a in enumerate(truth) for b in truth[:i] if a and b]
    return rows, pairs

rows, pairs = [], []
with cf.ThreadPoolExecutor(4) as ex:
    for r, p in ex.map(one, targets()):
        rows += r; pairs += p
print(f"{len(rows)} past requests; any two requests share a file in {sum(pairs)/len(pairs):.0%} of cases")
print("threshold  shown  names a right file  share of named files that are right")
for th in (0.2, .3, .35, .4, .45, .5, .55, .6, .65, .7):
    s = [r for r in rows if r[0] >= th]
    if s: print(f"{th:>8}  {len(s)/len(rows):5.0%}  {sum(r[1] > 0 for r in s)/len(s):10.0%} {sum(r[1] for r in s)/max(1, sum(r[2] for r in s)):22.0%}   n={len(s)}")
