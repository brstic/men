import json,subprocess,os,concurrent.futures as cf
AREAS=["skladište i zalihe","kuriri i dostava","mejlovi i obaveštenja","admin panel i dizajn","CI, izdanja i serveri","izveštaji i analitika","kupci i korisnički nalozi","marketing i sajt","povraćaji i reklamacije","performanse i keš"]
S="Pišeš izmišljene ali realistične beleške iz memorije projekta „Porudžbine” (Python servis za web prodavnicu malog tima). Odgovori SAMO JSON-om."
def one(a):
    q=f"""Napiši 19 zapisa iz oblasti: {a}. Svaki je jedna konkretna odluka, činjenica, ograničenje, postupak ili uzrok kvara iz stvarnog rada (brojevi, imena, datumi), 80-200 znakova, na srpskom latinicom. NE piši ništa o: formatu novca i zaokruživanju, formatu vremena, obliku HTTP grešaka, brisanju podataka, šta sme u log, formatu ID-jeva, stopama PDV-a, paginaciji, ponovnim pokušajima, HTTP klijentu i timeout-u, imenovanju testova, statusima porudžbine. JSON: {{"items":[{{"kind":"decision|fact|constraint|procedure|failure_cause","text":"...","rationale":"kratko zašto"}}]}}"""
    for _ in range(3):
        r=subprocess.run(["/Volumes/WORK/MEN/bench/vibemem/claude-pinned","-p","--model","sonnet","--restricted","--strict-mcp-config","--tools","","--no-session-persistence","--system-prompt",S,"--output-format","json"],input=q,cwd="../empty",env=dict(os.environ,MEN_IN_HOOK="1"),capture_output=True,text=True)
        try: t=json.loads(r.stdout)["result"]; return json.loads(t[t.index("{"):t.rindex("}")+1])["items"]
        except Exception as e: err=e
    print("ERR",a,err); return []
with cf.ThreadPoolExecutor(5) as ex: L=[x for l in ex.map(one,AREAS) for x in l]
json.dump(L,open("filler.json","w"),ensure_ascii=False,indent=0); print(len(L)); [print(x["kind"],x["text"][:150]) for x in L[::23]]
