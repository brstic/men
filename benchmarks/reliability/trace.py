import json,os,sqlite3,sys,hashlib,time
from datetime import datetime
sys.path.insert(0,"."); from tasks2 import T2
cond=sys.argv[1]; c=sqlite3.connect(f"seed/{cond}/home/men.db"); home=os.path.abspath(f"seed/{cond}/home")
ts=lambda a:datetime.fromisoformat(a.replace("Z","+00:00")).timestamp()
near=os.path.expanduser("~/.config/men/near/")
for t in T2:
    d=f"runs/haiku2/{cond}/{t[0]}-0"; L=[json.loads(l) for l in open(d+"/log.jsonl") if l.startswith("{")]; sid=next(e["session_id"] for e in L if e.get("session_id"))
    t0=ts(next(e["written_at"] for e in L if e.get("subtype")=="hook_started")); ss=next((ts(e["written_at"])-t0 for e in L if e.get("subtype")=="hook_response"),-1)
    key=c.execute("select key from memories where title like ? and status='active'",(t[2][:50]+"%",)).fetchone()[0]
    ev=c.execute("select kind,observed_ms/1000.0,substr(summary,1,30) from events where session_id=? order by observed_ms",(sid,)).fetchall()
    pr=[round(x[1]-t0,1) for x in ev if x[0]=="user_prompt"]; first=[round(x[1]-t0,1) for x in ev if x[0] in("tool_start","tool_ok")][:1]; edit=[round(x[1]-t0,1) for x in ev if x[0]=="tool_start"][:1]
    dl=c.execute("select item,delivered_at from delivered where session_id=?",(sid,)).fetchall(); mine=[round(ts(a)-t0,1) for i,a in dl if key in i]
    allT=sorted(round(ts(a)-t0,1) for i,a in dl); sj=glob if False else [f for f in os.listdir(near) if False]
    ok=json.load(open(d+"/result.json"))["ok"]; sp=[p for p in (os.path.join(home,"judge",sid),) if os.path.isdir(p)]
    print(f"{t[0]:<8} ok={ok!s:<5} start hook {ss:.1f}s  prompt {pr}  first tool {first} first edit {edit}  mine {mine}  delivered {len(dl)} at {sorted(set(allT))[:5]}  left {os.listdir(sp[0]) if sp else []}")
