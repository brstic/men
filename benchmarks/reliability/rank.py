"""How often does the judge name the right record? rank.py <men> <cond> <reps> [picks]"""
import subprocess,json,sys,os,sqlite3,concurrent.futures as cf
sys.path.insert(0,"."); from tasks2 import T2
src=open("heed.py").read(); ns={"__file__":os.path.abspath("heed.py")}; exec(src[:src.index("sys.path.insert(0,B)")],ns)
men,cond,reps=sys.argv[1],sys.argv[2],int(sys.argv[3]); h=os.path.abspath(f"seed/{cond}/home"); c=sqlite3.connect(h+"/men.db")
env=dict(os.environ,MEN_HOME=h,MEN_VAULT_KEYSTORE="off",MEN_NO_BACKGROUND="1",MEN_CLAUDE_BIN="/Volumes/WORK/MEN/bench/vibemem/claude-pinned")
A=[t for t in ns["T"]+T2 if len(sys.argv)<5 or t[0] in sys.argv[4].split(',')]
def key(t): return c.execute("select id from memories where title like ? and status='active' order by version desc",(t[2][:50]+"%",)).fetchone()[0]
K={t[0]:key(t) for t in A}
def one(a):
    t,k=a; f=f"/tmp/rank-{os.getpid()}-{t[0]}-{k}.json"; json.dump({"prompt":t[4],"before":[]},open(f,"w"))
    o=subprocess.run([men,"judge","--ask",f],cwd=f"seed/{cond}/repo",env=env,capture_output=True,text=True); os.unlink(f)
    try: p=json.loads(o.stdout)
    except Exception: return t[0],None,o.stderr[-150:]
    p=p if isinstance(p,list) else p.get("picks",p); return t[0],(p.index(K[t[0]])+1 if K[t[0]] in p else 0),len(p)
with cf.ThreadPoolExecutor(5) as ex: R=list(ex.map(one,[(t,k) for k in range(reps) for t in A]))
by={}
for n,r,l in R: by.setdefault(n,[]).append((r,l))
for n,v in by.items(): print(f"{n:<8}",v)
ok=[r for _,r,_ in R if r]; print("named",len(ok),"of",len(R),"| in first 10:",sum(r<=10 for r in ok),"| list length avg",sum(l for _,r,l in R if r is not None)/max(1,len(R)))
