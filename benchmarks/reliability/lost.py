"""Every message, tool call and session end of the runs must be in the store. lost.py <model dir> <cond>"""
import json,os,sqlite3,sys,glob,hashlib
m,cond=sys.argv[1:3]; h=os.path.abspath(f"seed/{cond}/home"); c=sqlite3.connect(h+"/men.db"); T=dict(prompt=[0,0],tool=[0,0],end=[0,0]); miss=[]
print("integrity",c.execute("pragma quick_check").fetchone()[0], "| still in spools", sum(len(glob.glob(x+"/*")) for x in (h+"/spool",os.path.expanduser("~/.config/men/spool/")+hashlib.sha256(h.encode()).hexdigest()[:16])))
for d in sorted(glob.glob(f"runs/{m}/{cond}/*/log.jsonl")):
    L=[json.loads(l) for l in open(d) if l.startswith("{")]; sid=next(e["session_id"] for e in L if e.get("session_id"))
    res={}
    for e in L:
        if e.get("type")=="user" and isinstance(e["message"]["content"],list):
            for x in e["message"]["content"]:
                if x.get("type")=="tool_result": res[x["tool_use_id"]]=str(x.get("content"))[:300]
    use=[x for e in L if e.get("type")=="assistant" for x in e["message"]["content"] if x["type"]=="tool_use" and not x["name"].startswith("mcp__men") and "No such tool" not in res.get(x["id"],"")]
    ev=c.execute("select kind,coalesce(payload,'')||coalesce(idem_key,'') from events where session_id=?",(sid,)).fetchall(); al=" ".join(x[1] for x in ev if x[0] in("tool_ok","tool_fail"))
    n=sum(x[0]=="user_prompt" for x in ev); T["prompt"][1]+=1; T["prompt"][0]+=n==1; n=sum(x[0]=="session_end" for x in ev); T["end"][1]+=1; T["end"][0]+=n>=1
    for u in use:
        T["tool"][1]+=1
        if u["id"] in al: T["tool"][0]+=1
        else: miss.append((d.split("/")[3],u["name"],res.get(u["id"],"")[:80]))
print({k:f"{a} of {b}" for k,(a,b) in T.items()}, miss[:8])
