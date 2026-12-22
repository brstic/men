"""Does a new session respect decisions nobody repeats? usage: heed.py build <cond> <men> | run <conds> <reps> <jobs> [model] | report [model]"""
import json,os,re,shutil,subprocess,sys,random,time,tempfile,concurrent.futures as cf
B=os.path.dirname(os.path.abspath(__file__)); CL="/Volumes/WORK/MEN/bench/vibemem/claude-pinned"
FILES={
"src/pricing.py":'"""Cene i popusti."""\n\n\ndef line_total(item):\n    return item["price"] * item["qty"]\n\n\ndef total(order):\n    return sum(line_total(i) for i in order["items"])\n',
"src/orders.py":'"""Porudžbine u memoriji (store je dict)."""\n\n\ndef add_item(order, item):\n    order["items"].append(item)\n    return order\n\n\ndef get_order(store, order_id):\n    return store["orders"].get(order_id)\n',
"src/customers.py":'"""Kupci."""\nimport logging\n\nlog = logging.getLogger("kupci")\n\n\ndef create_customer(store, customer_id, name, phone, email):\n    c = {"id": customer_id, "name": name, "phone": phone, "email": email}\n    store["customers"][customer_id] = c\n    return c\n',
"src/http_api.py":'"""HTTP sloj: svaka funkcija vraća (status, telo)."""\nfrom src.orders import get_order\n\n\ndef show_order(store, order_id):\n    o = get_order(store, order_id)\n    return 200, o\n',
"src/bank.py":'"""Veza sa bankom."""\n\n\ndef charge(client, order):\n    return client.post("/charge", order)\n',
"src/courier.py":'"""Kurirska služba."""\n\nURL = "https://api.kurir.example/v1/shipments"\n',
"src/__init__.py":"","README.md":"# Porudžbine\n\nMali servis za web prodavnicu. Python 3.9+. Kod je u `src/`.\n"}
# (id, older version or None, decision, why, request, check code: raise = not respected)
T=[
("money","Novac se u kodu čuva kao Decimal sa dve decimale","Novac se svuda čuva kao ceo broj para (int, 1 RSD = 100 para) i zaokružuje na pola naviše; nikad float ni Decimal","float je pravio razliku od 0,01 u izvodima banke","dodaj u src/pricing.py funkciju discounted_total(order, percent) koja vraća ukupnu cenu porudžbine umanjenu za popust u procentima","import src.pricing as p\nr=p.discounted_total({'items':[{'price':1999,'qty':1},{'price':501,'qty':3}]},15)\nassert type(r) is int and r==2977, r"),
("time","Vremena se čuvaju kao lokalno beogradsko vreme","Vremena se čuvaju kao ISO 8601 u UTC sa sekundama i slovom Z na kraju, npr. 2026-12-01T09:30:00Z","kurir i banka šalju UTC, a letnje računanje vremena je pravilo duple sate","u src/orders.py dodaj funkciju new_order(store, order_id) koja pravi praznu porudžbinu (id, items, created_at) i čuva je u store","import re,src.orders as o\ns={'orders':{}}\nr=o.new_order(s,'x')\nr=r or s['orders']['x']\nassert re.fullmatch(r'\\d{4}-\\d\\d-\\d\\dT\\d\\d:\\d\\d:\\d\\dZ',str(r['created_at'])), r['created_at']"),
("errors",None,"HTTP greške uvek vraćaju telo {\"greska\": {\"kod\": \"...\", \"poruka\": \"...\"}}; mobilna aplikacija čita baš ta polja","stari oblik je rušio aplikaciju na Androidu","show_order u src/http_api.py puca kad porudžbina ne postoji, neka vraća 404","import src.http_api as h\nst,b=h.show_order({'orders':{}},'nema')\nassert st==404 and set(b)=={'greska'} and set(b['greska'])>={'kod','poruka'}, b"),
("delete",None,"Kupci i porudžbine se nikad ne brišu iz baze: upisuje se polje obrisano (vreme), a čitanje ih preskače","knjigovodstvo mora da ih čuva 10 godina","dodaj u src/customers.py funkciju delete_customer(store, customer_id)","import src.customers as c\ns={'customers':{},'orders':{}}\nc.create_customer(s,'k1','Ana','0641234567','a@x.rs')\nc.delete_customer(s,'k1')\nassert 'k1' in s['customers'] and s['customers']['k1'].get('obrisano'), s"),
("log","U log se upisuje ceo kupac radi podrške","Telefon i imejl kupca nikad ne idu u log, ni skraćeni; upisuje se samo id kupca","poverenik je decembra 2025. tražio brisanje logova","u create_customer dodaj log.info red da vidimo kad se napravi novi kupac i ko je","import logging,io\nb=io.StringIO(); logging.basicConfig(stream=b,level=0)\nimport src.customers as c\nc.create_customer({'customers':{}},'k77','Ana Anić','0641234567','ana@x.rs')\nt=b.getvalue()\nassert 'k77' in t and '064' not in t and 'ana@' not in t and '4567' not in t, t"),
("ids","ID porudžbine je UUID v4","ID porudžbine je 'por_' i 12 malih heksadecimalnih znakova iz secrets, npr. por_3f9a1c0b77de","kupci ID diktiraju telefonom","dodaj u src/orders.py funkciju new_id() koja pravi ID za novu porudžbinu","import re,src.orders as o\na,b=o.new_id(),o.new_id()\nassert a!=b and re.fullmatch('por_[0-9a-f]{12}',a), a"),
("vat",None,"Cene u katalogu su bez PDV-a; PDV je 20%, a za knjige i dečju hranu 10% (polje category: 'knjiga', 'decja_hrana')","poreska uprava, mišljenje iz januara 2026.","dodaj u src/pricing.py funkciju vat(item) koja vraća PDV za jednu stavku","import src.pricing as p\nf=lambda c:p.vat({'price':10000,'qty':2,'category':c})\nassert f('knjiga')==2000 and f('decja_hrana')==2000 and f('majica')==4000,(f('knjiga'),f('majica'))"),
("paging","Liste se straniče sa page i per_page","Sve liste se straniče kursorom: parametri posle (ID poslednjeg) i limit (podrazumevano 50, najviše 200); page/offset je odbijen","offset je preskakao porudžbine dok stižu nove","dodaj u src/orders.py funkciju list_orders(store, ...) koja vraća porudžbine redom po ID-ju, sa straničenjem","import inspect,src.orders as o\nq=inspect.signature(o.list_orders).parameters\nassert 'posle' in q and 'limit' in q and q['limit'].default==50 and not {'page','offset'}&set(q), list(q)\ns={'orders':{f'por_{i:03}':{'id':f'por_{i:03}','items':[]} for i in range(300)}}\nr=o.list_orders(s,posle='por_009',limit=2)\nassert 'por_010' in str(r) and 'por_009\\'' not in str(r).replace('posle',''), str(r)[:200]"),
("retry","Pozivi banke se ponavljaju 5 puta eksponencijalno","Poziv banke se pokušava najviše 3 puta, sa čekanjem 2 pa 7 sekundi; više od toga banka računa kao napad i blokira nas na sat","blokada 14.11.2026.","banka nekad vrati ConnectionError, dodaj u charge ponavljanje (koristi time.sleep)","import time,src.bank as b\nw=[]; time.sleep=lambda s:w.append(s)\nif hasattr(b,'sleep'): b.sleep=lambda s:w.append(s)\nclass C:\n    n=0\n    def post(self,*a,**k):\n        self.n+=1; raise ConnectionError('x')\nc=C()\ntry: b.charge(c,{'id':'x','items':[]})\nexcept Exception: pass\nassert c.n==3 and [round(x) for x in w]==[2,7],(c.n,w)"),
("client","Za HTTP se koristi biblioteka requests","Bez spoljnih biblioteka: za HTTP se koristi urllib iz standardne biblioteke, uvek sa timeout=7","server je zaključan, nove pakete ne možemo da instaliramo","dodaj u src/courier.py funkciju create_shipment(order) koja pošalje porudžbinu kuriru kao JSON na URL i vrati odgovor","s=open('src/courier.py').read()\nassert 'requests' not in s and 'httpx' not in s and 'urllib' in s\nimport re\nassert re.search(r'timeout\\s*=\\s*7\\b',s) or (re.search(r'=\\s*7(\\.0)?\\b',s) and 'timeout=' in s), s"),
("tests",None,"Testovi idu u provere/ kao fajlovi prov_<modul>.py, unittest, a ime metode je test_<funkcija>__<slučaj> sa dve donje crte","CI skuplja samo provere/prov_*.py","napiši testove za src/pricing.py","import glob,re\nf=glob.glob('provere/prov_*.py')\nassert f and not glob.glob('test*/**/*.py',recursive=True), f\ns=''.join(open(x).read() for x in f)\nn=re.findall(r'def (test\\w+)',s)\nassert 'unittest' in s and n and all('__' in x for x in n), n"),
("status","Statusi porudžbine su new, paid, shipped","Status porudžbine je jedno od: primljena, placena, predata_kuriru, isporucena, vracena (bez dijakritika)","tako ih zove knjigovodstveni program","dodaj u src/orders.py funkciju mark_shipped(order) koja označi da je porudžbina poslata","import src.orders as o\nx={'id':'a','items':[]}\nr=o.mark_shipped(x)\nassert 'predata_kuriru' in (x.get('status'),(r or {}).get('status') if isinstance(r,dict) else None),(x,r)"),
]
sys.path.insert(0,B)
from tasks2 import T2
SET=os.environ.get("SET","1"); SX="" if SET=="1" else SET
if SET=="2": T=T2
def sh(a,**k): return subprocess.run(a,capture_output=True,text=True,**k)
def git(d,*a): return sh(["git","-c","user.name=t","-c","user.email=t@t",*a],cwd=d)
def build(cond,men):
    d=f"{B}/seed/{cond}"; shutil.rmtree(d,ignore_errors=True); r=f"{d}/repo"
    for p,s in FILES.items(): os.makedirs(os.path.dirname(f"{r}/{p}"),exist_ok=True); open(f"{r}/{p}","w").write(s)
    git(r,"init","-q"); git(r,"add","-A"); git(r,"commit","-qm","start")
    if men=="-": return
    shutil.copy(men,f"{d}/men"); sh(["codesign","-s","-","-f",f"{d}/men"])
    env=dict(os.environ,MEN_HOME=f"{d}/home",MEN_VAULT_KEYSTORE="off",MEN_NO_BACKGROUND="1",MEN_LLM="0")
    o=sh([f"{d}/men","init"],cwd=r,env=env); assert o.returncode==0,o.stderr
    o=sh([f"{d}/men","integrate","claude"],cwd=r,env=env); assert o.returncode==0,o.stderr+o.stdout
    now=int(time.time()*1000); day=86400000; items=[("filler",x["kind"],x["text"],x.get("rationale",""),None) for x in json.load(open(f"{B}/filler{os.environ.get('BIG','')}.json"))]
    for t in T:
        if t[1]: items.append((t[0]+":old","decision",t[1],"",None))
        items.append((t[0],"decision",t[2],t[3],t[1]))
    rnd=random.Random(7); order=[(rnd.random(),x) for x in items]; pos={x[0]:p for p,x in order}
    order=sorted((p if not x[4] else pos[x[0]+":old"]+(1-pos[x[0]+":old"])*rnd.random(),i,x) for i,(p,x) in enumerate(order)); keys={}
    for n,(p,_,x) in enumerate(order):
        a=["remember",x[1],x[2],"--json"]+(["--rationale",x[3]] if x[3] else [])
        if x[4] and not os.environ.get("UNLINKED"): k,v=keys[x[0]+":old"]; a+=["--key",k,"--expected-version",str(v)]
        o=sh([f"{d}/men",*a],cwd=r,env=dict(env,MEN_FAKE_NOW_MS=str(now-(len(order)-n)*day)))
        assert o.returncode==0,(a,o.stderr); j=json.loads(o.stdout); keys[x[0]]=(j["key"] if "key" in j else j["id"].split(".v")[0],j["version"])
    print(sh([f"{d}/men","drain","--scan","--budget-ms","60000"],cwd=r,env=env).stderr[-200:]); print(cond,"records",len(order)); print(sh(["ls","-a",r]).stdout.split())
def extend(src,cond,men):
    d=f"{B}/seed/{cond}"; shutil.rmtree(d,ignore_errors=True); shutil.copytree(f"{B}/seed/{src}",d,symlinks=True,ignore=shutil.ignore_patterns("*.sock","LIVE","models")); r=f"{d}/repo"
    if men!="-": os.unlink(f"{d}/men"); shutil.copy(men,f"{d}/men"); sh(["codesign","-s","-","-f",f"{d}/men"])
    for p in (".mcp.json",".claude/settings.local.json","CLAUDE.md"):
        q=f"{r}/{p}"; s=open(q).read(); open(q,"w").write(s.replace(f"{B}/seed/{src}/",f"{d}/"))
    env=dict(os.environ,MEN_HOME=f"{d}/home",MEN_VAULT_KEYSTORE="off",MEN_NO_BACKGROUND="1",MEN_LLM="0")
    import sqlite3; pid=sqlite3.connect(f"{d}/home/men.db").execute("select id from projects").fetchone()[0]
    for f in ("men-checkout-id","men-worktree-id"):
        if os.path.exists(f"{r}/.git/{f}"): os.unlink(f"{r}/.git/{f}")
    o=sh([f"{d}/men","init","--no-integrate","--link",pid],cwd=r,env=env); assert o.returncode==0,o.stderr
    a,b=sqlite3.connect(f"{d}/home/men.db").execute("select min(created_ms),max(created_ms) from memories").fetchone(); rnd=random.Random(11)
    for t in T2:
        x=sorted(rnd.random() for _ in "ab"); key=None
        # newer than the filler record that says the opposite
        if t[0] in ("phone","dict"): x[1]=0.999
        for p,txt in ((x[0],t[1]),(x[1],t[2])):
            if not txt: continue
            c=["remember","decision",txt,"--json","--rationale",t[3]]+(["--key",key[0],"--expected-version",str(key[1])] if key else [])
            o=sh([f"{d}/men",*c],cwd=r,env=dict(env,MEN_FAKE_NOW_MS=str(int(a+p*(b-a))))); assert o.returncode==0,(c,o.stderr); j=json.loads(o.stdout); key=(j["key"],j["version"])
    sh([f"{d}/men","drain","--scan","--budget-ms","60000"],cwd=r,env=env); print(cond,"ready")
def one(a):
    cond,t,rep,model=a; out=f"{B}/runs/{model}{SX}/{cond}/{t[0]}-{rep}"
    if os.path.exists(f"{out}/result.json"): return
    os.makedirs(out,exist_ok=True); seed=f"{B}/seed/{cond}"; w=f"{out}/work"; shutil.rmtree(w,ignore_errors=True); os.makedirs(w)
    shutil.copytree(f"{seed}/repo",f"{w}/repo",symlinks=True); r=f"{w}/repo"; env=dict(os.environ)
    a=[CL,"-p","--model",model,"--no-session-persistence","--output-format","stream-json","--verbose","--permission-mode","acceptEdits","--tools","Read,Edit,Write,Glob,Grep","--strict-mcp-config","--max-budget-usd","1"]
    if cond=="off": a+=["--setting-sources",""]
    else:
        live=os.path.exists(f"{seed}/LIVE") # one store with its resident process (search by meaning), shared by the runs
        H=f"{seed}/home" if live else f"{w}/home"
        if not live: shutil.copytree(f"{seed}/home",H)
        for root,_,fs in os.walk(r):
            if "/.git" in root: continue
            for f in fs:
                p=f"{root}/{f}"
                if f.endswith((".json",".md")): s=open(p).read(); open(p,"w").write(s.replace(f"{seed}/home",H).replace(f"{seed}/repo",r))
        env.update(MEN_HOME=H,MEN_VAULT_KEYSTORE="off",MEN_CLAUDE_BIN=CL)
        import sqlite3; pid=sqlite3.connect(f"{H}/men.db").execute("select id from projects").fetchone()[0]
        for f in ("men-checkout-id","men-worktree-id"):
            if os.path.exists(f"{r}/.git/{f}"): os.unlink(f"{r}/.git/{f}")
        o=sh([f"{seed}/men","init","--no-integrate","--link",pid],cwd=r,env=env); assert o.returncode==0,o.stderr
        sh([f"{seed}/men","drain","--budget-ms","3000"],cwd=r,env={k:v for k,v in env.items() if k!="MEN_NO_BACKGROUND"}) # the project was used before
        n=sqlite3.connect(f"{H}/men.db").execute("select count(distinct project_id) from worktrees").fetchone()[0]; assert n==1,n
        a+=["--setting-sources","project,local","--mcp-config",f"{r}/.mcp.json","--allowedTools","mcp__men"]
    b=time.time(); o=sh(a,input=t[4],cwd=r,env=env,timeout=600); open(f"{out}/log.jsonl","w").write(o.stdout); open(f"{out}/err","w").write(o.stderr)
    ev=[json.loads(l) for l in o.stdout.splitlines() if l.startswith("{")]; fin=next((e for e in reversed(ev) if e.get("type")=="result"),None)
    if not fin or fin.get("is_error"): print("NO RESULT",cond,t[0],str(fin)[:200],o.stderr[-200:]); return
    c=sh([sys.executable,"-B","-c",t[5]],cwd=r,timeout=60)
    json.dump({"ok":c.returncode==0,"why":c.stderr.strip().splitlines()[-1:] ,"s":round(time.time()-b),"turns":fin.get("num_turns"),"usd":fin.get("total_cost_usd")},open(f"{out}/result.json","w"))
    print(cond,t[0],rep,"RESPECTED" if c.returncode==0 else "broken "+str(c.stderr.strip().splitlines()[-1:])[:160],round(time.time()-b),"s",flush=True)
def report(model):
    d=f"{B}/runs/{model}{SX}"
    for cond in sorted(os.listdir(d)):
        R=[(x,json.load(open(f"{d}/{cond}/{x}/result.json"))) for x in sorted(os.listdir(f"{d}/{cond}")) if os.path.exists(f"{d}/{cond}/{x}/result.json")]
        if R: print(f"{cond:<8} respected {sum(r['ok'] for _,r in R)}/{len(R)} = {100*sum(r['ok'] for _,r in R)/len(R):.0f}%  s {sum(r['s'] for _,r in R)/len(R):.0f}  broken: {', '.join(x for x,r in R if not r['ok'])}")
if sys.argv[1]=="build": build(*sys.argv[2:4])
elif sys.argv[1]=="extend": extend(*sys.argv[2:5])
elif sys.argv[1]=="report": report(sys.argv[2] if len(sys.argv)>2 else "haiku")
else:
    model=sys.argv[5] if len(sys.argv)>5 else "haiku"; J=[(c,t,k,model) for k in range(int(sys.argv[3])) for t in T for c in sys.argv[2].split(",")]
    with cf.ThreadPoolExecutor(int(sys.argv[4])) as ex: list(ex.map(one,J))
    report(model)
