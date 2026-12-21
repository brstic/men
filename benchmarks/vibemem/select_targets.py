"""Pre-registered target selection (written before any run; do not edit after the first run).

Rule: python/js/ts/go/rust targets with 5..60 earlier trajectories whose files total <= 30 MB and at most
100 FAIL_TO_PASS tests (keeps disk, emulation and scoring time bounded; JVM/Swift images are excluded for
size). At most one target per repository (lowest sha256). Then ordered by sha256("men-v3:"+instance_id),
first 20. Nothing about difficulty, gold patches or memory content is looked at.
"""
import collections, hashlib, json, re, sys
import pyarrow.parquet as pq

DATA = sys.argv[1]
num = lambda s: int(re.search(r"-(\d+)$", s).group(1))
key = lambda s: hashlib.sha256(("men-v3:" + s).encode()).hexdigest()
index = json.load(open(f"{DATA}/history_index.json"))
by = collections.defaultdict(list)
for p, size in index.items():
    a = p.split("/")
    by[a[2]].append((num(a[3]), size, p))
pool = {}
for r in pq.read_table(f"{DATA}/test.parquet").to_pylist():
    h = sorted(x for x in by[r["repo"].replace("/", "__")] if x[0] < num(r["instance_id"]))
    if r["language"] not in ("python", "js", "ts", "go", "rust") or not 5 <= len(h) <= 60:
        continue
    if sum(x[1] for x in h) > 30e6 or len(r["FAIL_TO_PASS"]) > 100:
        continue
    c = dict(r, history=[x[2] for x in h])
    if r["repo"] not in pool or key(r["instance_id"]) < key(pool[r["repo"]]["instance_id"]):
        pool[r["repo"]] = c
picked = sorted(pool.values(), key=lambda r: key(r["instance_id"]))[:20]
json.dump(picked, open(f"{DATA}/targets20.json", "w"), default=str)
print(len(pool), "eligible;", len(picked), "picked;", sum(len(p["history"]) for p in picked), "history files")
for p in picked:
    print(p["language"], p["instance_id"], len(p["history"]))
