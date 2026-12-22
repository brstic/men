"""check.py <men> <dataset dir> <store dir>: does `men_recall` with the check answer, and stay silent when nothing is recorded?"""
import json,subprocess,sys,os,concurrent.futures as cf
men,ds,w=sys.argv[1:4]; Q=json.load(open(ds+"/questions.json")); F=json.load(open(ds+"/first-run-with.json"))["rows"]
D=json.load(open(ds+"/ds.json")); env=dict(os.environ,MEN_HOME=w+"/home",MEN_VAULT_KEYSTORE="off",MEN_NO_BACKGROUND="1",MEN_JUDGE="1",MEN_CLAUDE_BIN="/Volumes/WORK/MEN/bench/vibemem/claude-pinned")
def one(q):
    o=subprocess.run([men,"judge","--check",q["query"]],cwd=w+"/repo",env=env,capture_output=True,text=True)
    try: v=json.loads(o.stdout)
    except Exception: return q,None,o.stderr[-200:]
    return q,v,None
with cf.ThreadPoolExecutor(int(os.environ.get("J","4"))) as ex: R=list(ex.map(one,Q))
def ok(q,v):
    e=q.get("expect") or ""; return [i for i,r in enumerate(v["results"]) if e and e.lower() in json.dumps(r,ensure_ascii=False).lower()]
pos=[x for x in R if x[0].get("expect") and "neg" not in x[0]["kind"]]; neg=[x for x in R if x not in pos]
un=[x for x in R if x[1] is None or "Not checked" in str(x[1].get("note"))]; print("unchecked",len(un),[x[2] for x in un][:2])
h=[(q,v,ok(q,v)) for q,v,_ in pos if v]; print("found in 5:",sum(bool(i and i[0]<5) for *_,i in h),"first:",sum(bool(i and i[0]==0) for *_,i in h),"of",len(pos)); s=[x for x in neg if x[1] and not x[1]["results"]]; print("silent when nothing is recorded:",len(s),"of",len(neg))
for q,v,i in h:
    if not(i and i[0]<5): print("MISS",q["query"],"| expect",q["expect"],"| results",[r["title"][:60] for r in v["results"][:3]],"| similar",[r["title"][:60] for r in v.get("similar",[])])
for q,v,_ in neg:
    if v and v["results"]: print("SHOWN",q["query"],"->",[r["title"][:80] for r in v["results"][:3]])
