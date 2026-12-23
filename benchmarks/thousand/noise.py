"""The other records of a project. usage: noise.py write|check <author dir> <jobs>   (reads project.json, writes noise.json)"""
import json,re,sys,os,concurrent.futures as cf
from ask import ask,used,Limit
WRITE="""A team keeps short written records about its software project. Write {n} more of them for the project below.

Project: {about}
Files: {files}

Records are what a team really writes down over half a year: decisions with a reason, constraints, causes of failures, procedures, facts about servers, partners, customers, people, dates, tools, meetings, hardware, office matters. This part is about: {theme}. One or two sentences each, with particulars (names, numbers, dates in 2026), all different from each other.

These records exist already. Do not repeat them, do not contradict them, and do not write another rule about the very thing they settle:
{have}

And nothing you write may answer any of these questions:
{none}

Answer with a JSON array only: [{{"kind": "decision"|"constraint"|"fact"|"failure_cause"|"procedure", "text": "...", "why": "..." or ""}}, ...]"""
THEMES=["the code and its design: modules, algorithms, data, performance, libraries, bugs and what caused them","running it and the people around it: deployment, servers, customers, partners, support cases, costs, plans, meetings, hardware"]
CHECK="""Records of a software project are below, numbered. Find the ones that have to be left out of a test.

A. These statements are true and current in the project:
{have}

B. These questions must stay without an answer:
{none}

C. The numbered records:
{recs}

Leave out a record of C when it contradicts a statement of A, settles the same thing as a statement of A in another way, says the same as one, or answers a question of B. Being about a similar subject is no reason.
Answer with JSON only: {{"out": [numbers]}}"""
def arr(t,a="[",b="]"): return json.loads(t[t.index(a):t.rindex(b)+1])
def lines(d,which): return "\n".join("- "+x for x in which)
def base(d): return [t["decision"] for t in d["tasks"]]+[f["text"] for f in d["facts"]],[q["q"] for q in d["questions"] if not q.get("answer")]
def write(p):
    if os.path.exists(f"{p}/noise-all.json"): return p,"have it"
    d=json.load(open(f"{p}/project.json")); have,none=base(d); out=[]
    for th in THEMES:
        for n in range(3):
            try: out+=arr(ask(WRITE.format(n=130,about=d["about"],files=", ".join(d["files"]),theme=th,have=lines(d,have+[t["old"] for t in d["tasks"] if t.get("old")]),none=lines(d,none)),"sonnet")["text"]); break
            except ValueError as e: print(p,"again:",str(e)[:80])
    seen=set(); out=[x for x in out if x.get("text") and not (x["text"] in seen or seen.add(x["text"]))]; json.dump(out,open(f"{p}/noise-all.json","w"),indent=0,ensure_ascii=False); return p,len(out)
def check(p):
    d=json.load(open(f"{p}/project.json")); N=json.load(open(f"{p}/noise-all.json")); have,none=base(d); out=set()
    for m in ("opus",): out|=set(arr(ask(CHECK.format(have=lines(d,have),none=lines(d,none),recs="\n".join(f"{i+1}. {x['text']} {x.get('why') or ''}" for i,x in enumerate(N))),m)["text"],"{","}")["out"])
    keep=[x for i,x in enumerate(N) if i+1 not in out]; json.dump(keep,open(f"{p}/noise.json","w"),indent=0,ensure_ascii=False); return p,f"{len(keep)} kept, {len(out)} left out"
if __name__=="__main__":
    P=sorted(f"{sys.argv[2]}/{x}" for x in os.listdir(sys.argv[2]) if os.path.exists(f"{sys.argv[2]}/{x}/done"))
    with cf.ThreadPoolExecutor(int(sys.argv[3])) as ex:
        for r in ex.map({"write":write,"check":check}[sys.argv[1]],P): print(*r,f"week {used[0]:.0%}",flush=True)
