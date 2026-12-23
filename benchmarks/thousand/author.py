"""Projects written by Claude in empty folders. usage: author.py <work dir> <jobs> [p01,p02...]"""
import json,os,subprocess,sys,time,concurrent.futures as cf
B=os.path.dirname(os.path.abspath(__file__)); CL=os.environ.get("CLAUDE_BIN","claude")
P={"p01":("python","the appointment book of a group of veterinary clinics (slots, owners, animals, reminders)"),
"p02":("python","a double-entry bookkeeping library with bank statement import, used by small accounting offices"),
"p03":("python","the job queue and routing of picking robots in a warehouse"),
"p04":("python","a podcast hosting back end (episodes, RSS feeds, download statistics)"),
"p05":("python","the controller of commercial greenhouses (sensors, irrigation, alarms)"),
"p06":("js","usage metering and invoicing for a developer platform (events, plans, credits)"),
"p07":("js","matchmaking and lobbies of an online board game"),
"p08":("js","seat reservation and ticket sales for theatres"),
"p09":("js","dispatch and pricing of a regional cargo-bike courier"),
"p10":("js","a toolkit for translators (segments, glossaries, translation memory files)")}
def one(a):
    p,w=a; lang,what=P[p]; d=f"{w}/{p}"; os.makedirs(d,exist_ok=True)
    if subprocess.run([sys.executable,"-B",f"{B}/validate.py",f"{d}/project.json"],capture_output=True).returncode==0 and os.path.exists(f"{d}/done"): return p,"already done"
    open(f"{d}/validate.py","w").write(open(f"{B}/validate.py").read())
    ask=open(f"{B}/author.md").read().replace("@@PROJECT@@",what).replace("@@LANG@@","Python 3.9" if lang=="python" else "JavaScript (node, CommonJS)")
    t=time.time(); o=subprocess.run([CL,"-p","--model",os.environ.get("AUTHOR","opus"),"--setting-sources","","--strict-mcp-config","--tools","Read,Write,Edit,Bash","--allowedTools","Bash(python3:*)","Bash(node:*)","Bash(ls:*)","--permission-mode","acceptEdits","--no-session-persistence","--output-format","stream-json","--verbose"],input=ask,cwd=d,capture_output=True,text=True,timeout=5400)
    open(f"{d}/log.jsonl","w").write(o.stdout); ev=[json.loads(l) for l in o.stdout.splitlines() if l.startswith("{")]
    r=next((e for e in ev[::-1] if e.get("type")=="result"),{}); u=[e["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"] for e in ev if e.get("type")=="rate_limit_event" and "seven_day" in e["rate_limit_info"].get("unifiedWindows",{})]
    v=subprocess.run([sys.executable,"-B","validate.py","project.json"],cwd=d,capture_output=True,text=True); ok=v.returncode==0
    if ok: open(f"{d}/done","w").write("")
    return p,"VALID" if ok else "NOT VALID: "+v.stdout[:400],f"{time.time()-t:.0f}s",f"{r.get('num_turns')} turns",f"${r.get('total_cost_usd') or 0:.2f}","week",u[-1:] or str(r.get("result"))[:200]
if __name__=="__main__":
    w,j=sys.argv[1],int(sys.argv[2]); ps=sys.argv[3].split(",") if len(sys.argv)>3 else list(P)
    with cf.ThreadPoolExecutor(j) as ex:
        for f in cf.as_completed([ex.submit(one,(p,w)) for p in ps]): print(*f.result(),flush=True)
