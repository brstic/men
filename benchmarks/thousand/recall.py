"""Part C: is the right record found, and is nothing claimed when there is none? usage: recall.py run <projects> <work> <fts|search|recall> <jobs> | report <projects> <work>"""
import json,os,re,sqlite3,subprocess,sys,concurrent.futures as cf
from live import load,menv,boot,sh
CONFIDENT=5.5 # src/recall.rs CONFIDENT_SCORE
def fts(W,p,d,Q,ids):
    N=d["noise"]; db=sqlite3.connect(":memory:"); db.execute("create virtual table f using fts5(id unindexed,t)")
    db.executemany("insert into f values(?,?)",[(ids[f"{p}|{x['text']}"],x["text"]+" "+(x.get("why") or "")) for x in N+d["facts"]]+[(ids[f"{p}|{t['decision']}"],t["decision"]+" "+t["why"]) for t in d["tasks"]])
    for q in Q: r=[x[0] for x in db.execute("select id from f where f match ? order by bm25(f) limit 5",[" OR ".join(f'"{w}"' for w in re.findall(r"\w{2,}",q["q"]))])]; yield {"ids":r,"claims":bool(r)}
def search(W,p,d,Q,ids):
    for q in Q:
        o=sh([f"{W}/men","search",q["q"],"--json"],cwd=f"{W}/seed/{p}",env=menv(W)); v=json.loads(o.stdout); r=v["results"][:5]; yield {"ids":[x["id"] for x in r],"claims":any((x.get("score") or 0)>=CONFIDENT for x in r),"semantic":v["index_status"]["semantic"],"ms":v.get("millis")}
def recall(W,p,d,Q,ids):
    m=subprocess.Popen([f"{W}/men","mcp"],cwd=f"{W}/seed/{p}",env=menv(W),stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
    def call(i,method,params):
        m.stdin.write(json.dumps({"jsonrpc":"2.0","id":i,"method":method,"params":params})+"\n"); m.stdin.flush()
        for l in m.stdout:
            if json.loads(l).get("id")==i: return json.loads(l)
    call(0,"initialize",{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"bench","version":"1"}})
    for i,q in enumerate(Q):
        x=call(i+1,"tools/call",{"name":"men_recall","arguments":{"query":q["q"]}})["result"]; v=x.get("structuredContent") or json.loads(x["content"][0]["text"]); r=v.get("results",[])[:5]; yield {"ids":[y["id"] for y in r],"claims":bool(r),"note":(v.get("note") or "")[:60]}
    m.stdin.close(); m.wait(10)
def run(p,d,W,how):
    f=f"{W}/recall/{how}/{p}.json"
    if os.path.exists(f): return
    ids=json.load(open(f"{W}/ids.json")); F={x["id"]:x["text"] for x in d["facts"]}; out=[]
    for q,r in zip(d["questions"],globals()[how](W,p,d,d["questions"],ids)):
        want=ids[f"{p}|{F[q['answer']]}"] if q.get("answer") else None; out.append(dict(r,q=q["q"],want=want,ok=(want in r["ids"]) if want else not r["claims"],first=bool(want) and r["ids"][:1]==[want]))
    os.makedirs(os.path.dirname(f),exist_ok=True); json.dump(out,open(f,"w"),indent=0); print(how,p,sum(x["ok"] for x in out),"of",len(out),flush=True)
def report(W):
    R={}
    for h in ("fts","search","recall"):
        if not os.path.isdir(f"{W}/recall/{h}"): continue
        R[h]={p[:3]:json.load(open(f"{W}/recall/{h}/{p}")) for p in sorted(os.listdir(f"{W}/recall/{h}"))}; a=[x for v in R[h].values() for x in v if x["want"]]; n=[x for v in R[h].values() for x in v if not x["want"]]
        print(f"{h:<7} found in first 5: {sum(x['ok'] for x in a)}/{len(a)} = {100*sum(x['ok'] for x in a)/len(a):.1f}% · first: {sum(x['first'] for x in a)} · nothing claimed when there is no answer: {sum(x['ok'] for x in n)}/{len(n)} · all: {sum(x['ok'] for x in a+n)}/{len(a+n)}")
    for a,b in (("search","fts"),("recall","fts"),("recall","search")):
        if a in R and b in R: D={p:[x["ok"]-y["ok"] for x,y in zip(R[a][p],R[b][p]) if x["want"]] for p in R[a] if p in R[b]}; n=sum(map(len,D.values())); lo,hi=boot(D); print(f"{a} − {b}, found: {100*sum(map(sum,D.values()))/n:+.1f} points, 95% [{100*lo:+.1f}, {100*hi:+.1f}]")
if __name__=="__main__":
    what,A,W=sys.argv[1:4]; A,W=os.path.abspath(A),os.path.abspath(W)
    if what=="report": report(W)
    else:
        with cf.ThreadPoolExecutor(int(sys.argv[5])) as ex:
            for x in [ex.submit(run,p,d,W,sys.argv[4]) for p,d in load(A).items()]: x.result()
        report(W)
