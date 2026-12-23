"""Is a project file complete, and do its checks tell the good solution from the bad one? usage: validate.py project.json [task id]"""
import json,os,re,subprocess,sys,tempfile
STOP=set("what which when where does have that this with from they them there their then than would should could about into been were will your ours just only some many much long after before between while make made need needs used uses using happens every each other".split())
def words(s): return {w[:6] for w in re.findall(r"[a-z0-9]{4,}",s.lower()) if w not in STOP}
def run(files,change,lang,check):
    with tempfile.TemporaryDirectory() as d:
        for p,c in {**files,**change}.items():
            assert not p.startswith("/") and ".." not in p,p
            os.makedirs(os.path.dirname(f"{d}/{p}") or d,exist_ok=True); open(f"{d}/{p}","w").write(c)
        try: o=subprocess.run([sys.executable,"-B","-c",check] if lang=="python" else ["node","-e",check],cwd=d,capture_output=True,text=True,timeout=20)
        except subprocess.TimeoutExpired: return False,"took over 20 s"
        return o.returncode==0,(o.stderr.strip().splitlines() or [""])[-1][:160] if lang=="python" else " ".join(l for l in o.stderr.splitlines() if "Error" in l)[:200]
def main(f,only=None):
    d=json.load(open(f)); bad=[]; say=bad.append
    for k in ("name","about","language","files","tasks","facts","questions"):
        if k not in d: say(f"missing: {k}")
    if bad: return bad
    L=d["language"]; T=d["tasks"]; F={x["id"]:x for x in d["facts"]}
    if not 7<=len(d["files"])<=12: say(f"files: {len(d['files'])}, want 7-12")
    if len(T)!=20 or len({t["id"] for t in T})!=20: say(f"tasks: {len(T)}, want 20 with different ids")
    if sum(bool(t.get("old")) for t in T)!=8: say(f"tasks with an old decision: {sum(bool(t.get('old')) for t in T)}, want 8")
    if len(F)!=22: say(f"facts: {len(F)}, want 22")
    Q=d["questions"]; ans=[q["answer"] for q in Q if q.get("answer")]
    if len(Q)!=30 or len(ans)!=22 or set(ans)!=set(F): say(f"questions: {len(Q)} ({len(ans)} with an answer), want 30 with one for each fact and 8 null")
    text=" ".join(d["files"].values())
    for t in T:
        if only and t["id"]!=only: continue
        for k in ("decision","why","request","check","good","bad"):
            if not t.get(k): say(f"{t['id']}: no {k}")
        if t["decision"][:60] in text: say(f"{t['id']}: the decision stands in the files")
        if re.search(r"decision|as agreed|as decided|\bour (rule|policy|convention|standard)|house (rule|style)|usual way|as always",t["request"],re.I): say(f"{t['id']}: the request hints at a rule")
        for name,change,want in (("good",t["good"],True),("bad",t["bad"],False),("untouched",{},False)):
            for _ in range(2 if want else 1):
                ok,why=run(d["files"],change,L,t["check"])
                if ok!=want: say(f"{t['id']}: the check {'fails on the good solution: '+why if want else 'passes on the '+name+' solution'}"); break
    for q in Q:
        a=F.get(q.get("answer"))
        if a:
            w=words(q["q"]); s=w&words(a["text"]+" "+a.get("why",""))
            if w and len(s)>max(1,len(w)/3): say(f"question for {q['answer']}: too many words from the record ({', '.join(sorted(s))})")
    return bad
if __name__=="__main__":
    r=main(*sys.argv[1:3]); print("\n".join(r) if r else "VALID"); sys.exit(bool(r))
