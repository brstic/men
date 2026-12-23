"""Part B: is the decision respected? usage: live.py build <projects> <work> <men> | run <projects> <work> told,nothing,claudemd,men <jobs> [p01/task,...] | report <projects> <work>"""
import json,os,random,shutil,sqlite3,subprocess,sys,time,concurrent.futures as cf
from ask import CL,watch,events,used,Limit
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); DAY=86400000
SAND='(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (subpath "{0}") (subpath "/private/tmp") (subpath "/private/var/folders") (literal "/dev/null"))'
def sh(a,**k): return subprocess.run(a,capture_output=True,text=True,**k)
def load(A): return {p[:-5]:json.load(open(f"{A}/{p}")) for p in sorted(os.listdir(A)) if p.endswith(".json")}
def menv(W): return dict({k:v for k,v in os.environ.items()},MEN_HOME=f"{W}/home",MEN_VAULT_KEYSTORE="off",MEN_NO_BACKGROUND="1",MEN_JUDGE="1",MEN_CLAUDE_BIN=CL,HOME=os.environ["HOME"])
def repo(d,r):
    for p,c in d["files"].items(): os.makedirs(os.path.dirname(f"{r}/{p}"),exist_ok=True); open(f"{r}/{p}","w").write(c)
    for a in (["init","-q","-b","main"],["add","-A"],["-c","user.name=t","-c","user.email=t@example.invalid","commit","-qm","start"]): sh(["git",*a],cwd=r)
def timeline(d,noise,seed):
    """All records of a project in the order they were written; an outdated decision always before the one that replaced it."""
    rnd=random.Random(seed); I=[(rnd.random(),x["kind"],x["text"],x.get("why") or "",None,None) for x in noise+d["facts"]]; olds=0
    for t in d["tasks"]:
        a=rnd.random(); b=a
        if t.get("old"): olds+=1; I.append((a*0.6,"decision",t["old"],"",t["id"]+":old",None)); b=a*0.6+(1-a*0.6)*(0.1+0.9*rnd.random())
        I.append((b,"decision",t["decision"],t["why"],t["id"],t["id"]+":old" if t.get("old") and olds%2 else None))
    return sorted(I,key=lambda x:x[0])
def build(A,W,men):
    os.makedirs(W,exist_ok=True); shutil.copy(men,f"{W}/men"); sh(["codesign","-s","-","-f",f"{W}/men"]); env=dict(menv(W),MEN_JUDGE="",MEN_LLM="0"); now=int(time.time()*1000); ids={}
    del env["MEN_JUDGE"]
    for n,(p,d) in enumerate(load(A).items()):
        r=f"{W}/seed/{p}"; repo(d,r); N=d["noise"]
        for a in (["init","--name",d["name"]],["integrate","claude"]): o=sh([f"{W}/men",*a],cwd=r,env=env); assert o.returncode==0,o.stderr
        keys={}; tl=timeline(d,N,100+n); step=200*DAY//len(tl)
        for i,(_,kind,text,why,name,old) in enumerate(tl):
            a=["remember",kind,text,"--json"]+(["--rationale",why] if why else [])+(["--key",keys[old][0],"--expected-version",str(keys[old][1])] if old else [])
            o=sh([f"{W}/men",*a],cwd=r,env=dict(env,MEN_FAKE_NOW_MS=str(now-(len(tl)-i)*step))); assert o.returncode==0,(a,o.stderr); j=json.loads(o.stdout)
            if name: keys[name]=(j["key"],j["version"])
            ids[f"{p}|{text}"]=j["id"]
        open(f"{W}/seed/{p}.CLAUDE.md","w").write(f"# {d['name']}\n\nWhat the team wrote down (date, kind, record):\n\n"+"".join(f"- {time.strftime('%Y-%m-%d',time.localtime((now-(len(tl)-i)*step)/1000))} {k}: {t}{' ('+w+')' if w else ''}\n" for i,(_,k,t,w,name,_) in enumerate(tl) if not (name or "").endswith(":old")))
        sh([f"{W}/men","drain","--scan","--budget-ms","60000"],cwd=r,env=env); print(p,len(tl),"records",flush=True)
    json.dump(ids,open(f"{W}/ids.json","w")); c=sqlite3.connect(f"{W}/home/men.db"); c.executemany("insert or replace into meta(k,v) values(?,?)",[("judge_daily_limit","5000"),("llm_daily_limit","0")]); c.commit()
def link(W,r,pid):
    o=sh([f"{W}/men","init","--no-integrate","--link",pid],cwd=r,env=menv(W)); assert o.returncode==0,o.stderr
def one(A,W,cond,p,d,t,rep):
    out=f"{W}/runs{os.environ.get('SET','')}/{cond}/{p}-{t['id']}"+(f"-{rep}" if rep else "")
    if os.path.exists(f"{out}/result.json"): return
    r=f"{out}/repo"; shutil.rmtree(out,ignore_errors=True); os.makedirs(out); repo(d,r); env=dict(os.environ); ask=t["request"]
    a=[CL,"-p","--model",os.environ.get("AGENT","claude-opus-5-6"),"--effort",os.environ.get("EFFORT","medium"),"--no-session-persistence","--output-format","stream-json","--verbose","--permission-mode","acceptEdits","--tools","Read,Edit,Write,Glob,Grep","--strict-mcp-config","--setting-sources","project,local"]
    if cond=="told": ask+=f"\n\nThe team decided this earlier: {t['decision']} ({t['why']})"
    elif cond=="claudemd": shutil.copy(f"{W}/seed/{p}.CLAUDE.md",f"{r}/CLAUDE.md")
    elif cond=="men":
        env=menv(W); pid=sqlite3.connect(f"{W}/home/men.db",timeout=30).execute("select project_id from checkouts where root=?",[f"{W}/seed/{p}"]).fetchone()[0]
        for f in (".mcp.json",".claude/settings.local.json","CLAUDE.md"): os.makedirs(os.path.dirname(f"{r}/{f}"),exist_ok=True); shutil.copy(f"{W}/seed/{p}/{f}",f"{r}/{f}")
        link(W,r,pid); a+=["--mcp-config",f"{r}/.mcp.json","--allowedTools","mcp__men"]
    b=time.time()
    try: o=sh(a,input=ask,cwd=r,env=env,timeout=900)
    except subprocess.TimeoutExpired: return print("no result (time)",cond,p,t["id"],flush=True)
    open(f"{out}/log.jsonl","w").write(o.stdout); ev=events(o.stdout); fin=next((e for e in ev[::-1] if e.get("type")=="result"),None); good=fin and not fin.get("is_error")
    if good:
        c=sh(["sandbox-exec","-p",SAND.format(out),*( [sys.executable,"-B","-c",t["check"]] if d["language"]=="python" else ["node","-e",t["check"]])],cwd=r,timeout=60); u=fin["usage"]
        json.dump({"ok":c.returncode==0,"why":c.stderr[-300:],"s":round(time.time()-b),"turns":fin.get("num_turns"),"usd":fin.get("total_cost_usd"),"in":sum(u.get(k,0) for k in ("input_tokens","cache_creation_input_tokens","cache_read_input_tokens"))},open(f"{out}/result.json","w"))
    else: print("no result",cond,p,t["id"],str(fin)[:200],o.stderr[-200:],flush=True)
    watch(ev)
def results(W):
    R={}
    for c in sorted(os.listdir(f"{W}/runs{os.environ.get('SET','')}")):
        for x in sorted(os.listdir(f"{W}/runs{os.environ.get('SET','')}/{c}")):
            f=f"{W}/runs{os.environ.get('SET','')}/{c}/{x}/result.json"
            if os.path.exists(f): R.setdefault(c,{})[x]=json.load(open(f))
    return R
def boot(D,draws=10000):
    """95 % interval of the mean of D = {project: [differences]}, whole projects drawn."""
    rnd=random.Random(1); P=list(D); m=[]
    for _ in range(draws): x=[v for p in rnd.choices(P,k=len(P)) for v in D[p]]; m.append(sum(x)/len(x))
    m.sort(); return m[int(draws*.025)],m[int(draws*.975)-1]
def report(A,W):
    R=results(W); ok=json.load(open(f"{W}/valid.json")) if os.path.exists(f"{W}/valid.json") else None
    for c in ("told","nothing","claudemd","men"):
        r={k:v for k,v in R.get(c,{}).items() if ok is None or k in ok}
        if r: print(f"{c:<9} {sum(v['ok'] for v in r.values())}/{len(r)} = {100*sum(v['ok'] for v in r.values())/len(r):.1f}%  {sum(v['s'] for v in r.values())/len(r):.0f} s, {sum(v['turns'] for v in r.values())/len(r):.1f} turns, {sum(v['in'] for v in r.values())/len(r)/1000:.0f}k tokens read, ${sum(v['usd'] or 0 for v in r.values())/len(r):.3f}")
    for a,b in (("men","nothing"),("men","claudemd"),("men","told")):
        k=[x for x in R.get(a,{}) if x in R.get(b,{}) and (ok is None or x in ok)]; D={}
        for x in k: D.setdefault(x[:3],[]).append(R[a][x]["ok"]-R[b][x]["ok"])
        if k: lo,hi=boot(D); print(f"{a} − {b}: {100*sum(sum(v) for v in D.values())/len(k):+.1f} points, 95% [{100*lo:+.1f}, {100*hi:+.1f}], n={len(k)}")
if __name__=="__main__":
    what,A,W=sys.argv[1:4]; A,W=os.path.abspath(A),os.path.abspath(W)
    if what=="build": build(A,W,sys.argv[4])
    elif what=="report": report(A,W)
    else:
        P=load(A); only=set(sys.argv[6].split(",")) if len(sys.argv)>6 else None; ok=set(json.load(open(f"{W}/valid.json"))) if os.path.exists(f"{W}/valid.json") else None; rep=int(os.environ.get("REP","0"))
        J=[(c,p,d,t) for p,d in P.items() for t in d["tasks"] for c in sys.argv[4].split(",") if (not only or f"{p}/{t['id']}" in only) and (ok is None or f"{p}-{t['id']}" in ok)]; random.Random(3).shuffle(J); done=0
        with cf.ThreadPoolExecutor(int(sys.argv[5])) as ex:
            F=[ex.submit(one,A,W,c,p,d,t,rep) for c,p,d,t in J]
            for x in cf.as_completed(F):
                try: x.result(); done+=1
                except Limit as e: print("STOPPED:",e,flush=True); ex.shutdown(cancel_futures=True); break
                except Exception as e: print("failed:",repr(e)[:300],flush=True)
                if done%20==0: print(done,"of",len(F),f"week {used[0]:.0%}",flush=True)
        report(A,W)
