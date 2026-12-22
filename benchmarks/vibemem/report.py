"""Results of the runs so far: resolved, steps, tokens per condition, paired differences with 95% intervals."""
import glob, json, os, random, sys
from collections import defaultdict
from common import *
MODEL = os.environ.get("VMB_MODEL", "haiku")
R = defaultdict(lambda: defaultdict(dict))
for f in glob.glob(f"{ROOT}/runs/{MODEL}/*/*/*/result.json"):
    r = json.load(open(f)); R[r["instance"]][r["cond"]][r["rep"]] = r
conds = sys.argv[1].split(",") if len(sys.argv) > 1 else ["off", "v2", "v3"]
def runs(t, c):
    if R[t][c]: return list(R[t][c].values())
    p = f"{ROOT}/memory/{c}/{t}.txt"  # memory that adds nothing is the same as none
    return list(R[t]["off"].values()) if c != "off" and os.path.exists(p) and not open(p).read().strip() else []
ts = sorted(t for t in R if all(runs(t, c) for c in conds))
mean = lambda v: sum(v) / len(v)
val = {"resolved": lambda r: float(r["resolved"]), "steps": lambda r: r["steps"], "output tokens": lambda r: r["out"], "input tokens": lambda r: r["in"]}
print(f"{len(ts)} targets with every condition; runs: " + ", ".join(f"{c} {sum(len(runs(t, c)) for t in ts)}" for c in conds))
for m, f in val.items():
    print(f"\n{m}")
    base = {t: mean([f(r) for r in runs(t, 'off')]) for t in ts}
    for c in conds:
        x = {t: mean([f(r) for r in runs(t, c)]) for t in ts}
        line = f"  {c:<5} {mean(list(x.values())):10.2f}" if m != "resolved" else f"  {c:<5} {mean(list(x.values())):10.1%}"
        if c != "off":
            d = [x[t] - base[t] for t in ts]; g = random.Random(1)
            b = sorted(mean([d[g.randrange(len(d))] for _ in d]) for _ in range(10000))
            k = 100 if m == "resolved" else 1
            line += f"   difference {mean(d)*k:+.2f}  95% [{b[250]*k:+.2f}, {b[9750]*k:+.2f}]" + (" points" if k == 100 else f"  ({mean(d)/mean(list(base.values())):+.0%})")
        print(line)
for c in conds[1:]:
    br = [t for t in ts if mean([r["resolved"] for r in runs(t, "off")]) > .5 and mean([r["resolved"] for r in runs(t, c)]) < .5]
    fx = [t for t in ts if mean([r["resolved"] for r in runs(t, "off")]) < .5 and mean([r["resolved"] for r in runs(t, c)]) > .5]
    print(f"\n{c}: newly solved {len(fx)} {fx}; broken by memory {len(br)} {br}")
print("\nper target (share resolved / mean steps)")
for t in ts:
    print(f"  {t:<40}" + "  ".join(f"{c} {mean([r['resolved'] for r in runs(t, c)]):.2f}/{mean([r['steps'] for r in runs(t, c)]):.0f}" for c in conds))
