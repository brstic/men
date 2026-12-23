"""Small result files for the repository, without any text of LongMemEval. usage: publish.py <work of B and C> <dir of A>; writes results/{a,b,c}.json"""
import glob,json,os,sys
W,L=sys.argv[1:3]; os.makedirs("results",exist_ok=True)
def w(n,x): open(f"results/{n}.json","w").write("{\n"+",\n".join(f"{json.dumps(k)}: {json.dumps(v,ensure_ascii=False)}" for k,v in x.items())+"\n}\n")
B={}
for f in sorted(glob.glob(f"{W}/runs/*/*/result.json")): c,k=f.split("/")[-3:-1]; r=json.load(open(f)); B.setdefault(k,{})[c]={"ok":r["ok"],"s":r["s"],"usd":round(r["usd"],4),"tokens_read":r["in"],"turns":r["turns"]}
A={}
for f in sorted(glob.glob(f"{L}/runs/*/*.json")): r=json.load(open(f)); A.setdefault(f.split("/")[-1][:-5],{})[f.split("/")[-2]]=r["ok"]
C={}
for f in sorted(glob.glob(f"{W}/recall/*/*.json")):
    h,p=f.split("/")[-2:]
    for i,x in enumerate(json.load(open(f))): C.setdefault(f"{p[:3]}-{i+1:02}",{"question":x["q"],"has_answer":bool(x["want"])})[h]={"ok":x["ok"],"first":x["first"]}
w("a",A); w("b",B); w("c",C); print(len(A),len(B),len(C))
