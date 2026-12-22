"""Continuing interrupted work. Session 1 = the first half of a saved run without memory, replayed in its
container; session 2 = a new agent in exactly that container state, with the same words in every condition:
  off      nothing added (it still gets the full request and the changes left in the working tree)
  handoff  MEN's handoff as it was (what happened, which files, which tests)
  desk     the handoff plus the lines that were being read, the change so far and the last notes
usage: continue.py prepare|run|report [--set dev|test] [--reps 3] [--jobs 3] [--conds off,handoff,desk]"""
import argparse, concurrent.futures as cf, hashlib, json, os, random, re, shutil, sys, tempfile, threading, time, uuid
from common import *

MODEL = os.environ.get("VMB_MODEL", "haiku")
CONT = f"{ROOT}/cont"
NOTE = ("An earlier session was working on this request in this repository and was interrupted before it finished. "
        "Its changes so far, if any, are still in the working tree. Continue from where it stopped and finish the request.")
MEN = os.environ.get("VMB_MEN", "")
CLAUDE = os.environ.get("VMB_CLAUDE", "claude")  # a pinned copy: the installed one may update itself in the middle

def first_half(iid):
    """[(command, exit code, output, note before it)] of the first half of repetition 0 without memory."""
    log = f"{ROOT}/runs/{MODEL}/off/{iid}/0/log.jsonl"
    calls, res, note = [], {}, ""
    for l in open(log):
        if not l.startswith("{"): continue
        e = json.loads(l)
        for c in (e.get("message") or {}).get("content") or [] if e.get("type") in ("assistant", "user") else []:
            if not isinstance(c, dict): continue
            if c.get("type") == "text" and e["type"] == "assistant": note = c["text"]
            if c.get("type") == "tool_use": calls.append((c["id"], c["input"].get("command", ""), int(c["input"].get("timeout") or 180), note)); note = ""
            if c.get("type") == "tool_result":
                x = c.get("content"); res[c["tool_use_id"]] = x if isinstance(x, str) else "".join(y.get("text", "") for y in x or [])
    out = []
    for i, cmd, to, n in calls:
        t = res.get(i, ""); m = re.match(r"exit code (-?\d+)\n?", t)
        out.append({"cmd": cmd, "rc": int(m.group(1)) if m else 0, "out": t[m.end():] if m else t, "note": n, "timeout": to})
    return out[:(len(out) + 1) // 2], len(out)

def chosen(which):
    """Targets whose first run took at least 6 steps; the first 5 by hash are for development, the rest are the test."""
    gold = json.load(open(f"{ROOT}/gold.json"))
    ts = [t for t in targets() if gold.get(t["instance_id"], {}).get("ok") and first_half(t["instance_id"])[1] >= 6]
    ts.sort(key=lambda t: hashlib.sha256(("continue:" + t["instance_id"]).encode()).hexdigest())
    return ts[:5] if which == "dev" else ts[5:] if which == "test" else ts

def prepare(t):
    i, wd = t["instance_id"], workdir(t)
    base = f"{CONT}/{i}"; image = "vmb-cont/" + re.sub(r"[^a-z0-9.-]+", "-", i.lower())
    half, total = first_half(i)
    if not os.path.exists(f"{base}/state.json"):
        shutil.rmtree(base, ignore_errors=True); os.makedirs(base)
        box = "vmb-" + uuid.uuid4().hex[:10]
        r = sh("docker", "run", "-d", "--name", box, "--platform", "linux/amd64", "--network", "none", "--memory", "2500m", "-w", wd, t["image_name"], "sleep", "infinity")
        if r.returncode: raise SystemExit(r.stderr)
        try:
            other = []
            for n, s in enumerate(half):
                r = sh("docker", "exec", "-w", wd, box, "timeout", str(max(5, min(s["timeout"], 600))), "bash", "-lc", s["cmd"])
                if (r.returncode == 0) != (s["rc"] == 0): other.append(n)
            left = own_changes(t, sh("docker", "exec", "-w", wd, box, "bash", "-c", "cp .git/index /tmp/.i; GIT_INDEX_FILE=/tmp/.i git add -A >/dev/null 2>&1; GIT_INDEX_FILE=/tmp/.i git diff --cached --binary HEAD; rm -f /tmp/.i").stdout)
            c = sh("docker", "commit", box, image)
            if c.returncode: raise SystemExit(c.stderr)
        finally:
            sh("docker", "rm", "-f", box)
        open(f"{base}/left.diff", "w").write(left)
        json.dump({"image": image, "replayed": len(half), "of": total, "other_outcome": other}, open(f"{base}/state.json", "w"))
    # the store: only what the first session did, imported as interrupted work
    repo, home = f"{base}/repo", f"{base}/home"
    shutil.rmtree(repo, ignore_errors=True); shutil.rmtree(home, ignore_errors=True)
    shutil.copytree(f"{ROOT}/stores/{i}/repo", repo, symlinks=True)
    for p in ("men-checkout-id", "men-worktree-id"):
        if os.path.exists(f"{repo}/.git/{p}"): os.unlink(f"{repo}/.git/{p}")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("MEN_", "CLAUDECODE", "CLAUDE_CODE"))}
    env.update(MEN_HOME=home, MEN_VAULT_KEYSTORE="off", MEN_NO_BACKGROUND="1", MEN_LLM="0")
    def men(*a, **k):
        r = sh(MEN, *a, cwd=repo, env=dict(env, **k), timeout=900)
        if r.returncode: raise SystemExit(f"{i} {a[0]}: {r.stderr[-400:]}")
        return r.stdout
    men("init", "--no-integrate"); men("drain", "--scan")
    real = os.path.realpath(repo)
    host = lambda s: re.sub(re.escape(wd) + r"(?=[/\s;&|\"')]|$)", lambda _: real, s)
    ep = {"id": "session-1", "ask": t["problem_statement"], "open": True, "steps": [dict(s, cmd=host(s["cmd"]), out=s["out"][-4000:]) for s in half]}
    open(f"{base}/ep.jsonl", "w").write(json.dumps(ep) + "\n")
    left = open(f"{base}/left.diff").read()
    if left.strip():
        r = sh("git", "apply", "--whitespace=nowarn", f"{base}/left.diff", cwd=repo)
        if r.returncode: raise SystemExit(f"{i}: {r.stderr[-300:]}")
    men("import-episodes", f"{base}/ep.jsonl"); men("snapshot")
    info = dict(json.load(open(f"{base}/state.json")), instance=i, left=len(left))
    for cond, off in (("handoff", "desk"), ("desk", "")):
        x = men("resume", MEN_FEATURES_OFF=off).replace(real, wd).replace(repo, wd)
        open(f"{base}/{cond}.txt", "w").write(x); info[cond] = len(x)
    return info

def run(t, cond, rep):
    from agent import SYSTEM, EMPTY
    i, wd = t["instance_id"], workdir(t)
    out = f"{ROOT}/runs/continue-{MODEL}/{cond}/{i}/{rep}"
    if os.path.exists(f"{out}/result.json"): return json.load(open(f"{out}/result.json"))
    os.makedirs(out, exist_ok=True)
    iface = t.get("interface") or ""
    ask = f"<request>\n{t['problem_statement']}\n</request>\n" + (f"\n<interface>\n{iface}\n</interface>\n" if iface else "") + f"\n{NOTE}\n"
    if cond != "off":
        ask += f"\n<system-reminder>\nUserPromptSubmit hook additional context: {open(f'{CONT}/{i}/{cond}.txt').read().strip()}\n</system-reminder>\n"
    box = "vmb-" + uuid.uuid4().hex[:10]
    r = sh("docker", "run", "-d", "--name", box, "--platform", "linux/amd64", "--network", "none", "--memory", "2500m", "--pids-limit", "2000", "-w", wd, json.load(open(f"{CONT}/{i}/state.json"))["image"], "sleep", "infinity")
    if r.returncode: raise SystemExit(r.stderr)
    a = time.time()
    try:
        here = os.path.dirname(os.path.abspath(__file__))
        cfg = json.dumps({"mcpServers": {"box": {"command": sys.executable, "args": ["-I", f"{here}/box_mcp.py", box, wd], "env": {k: os.environ[k] for k in ("DOCKER_HOST", "DOCKER_CONFIG", "PATH", "HOME") if k in os.environ}}}})
        r = sh(CLAUDE, "-p", "--model", MODEL, "--restricted", "--strict-mcp-config", "--mcp-config", cfg, "--tools", "", "--allowedTools", "mcp__box__bash",
               "--system-prompt", SYSTEM, "--no-session-persistence", "--max-budget-usd", "1.5", "--output-format", "stream-json", "--verbose", input=ask, cwd=EMPTY, env=dict(os.environ, MCP_TOOL_TIMEOUT="700000", MEN_IN_HOOK="1"), timeout=2400)
        open(f"{out}/log.jsonl", "w").write(r.stdout)
        ev = [json.loads(l) for l in r.stdout.splitlines() if l.startswith("{")]
        fin = next((e for e in reversed(ev) if e.get("type") == "result"), {})
        if not fin or (fin.get("is_error") and fin.get("num_turns", 0) <= 1) or "limit" in str(fin.get("result", "")).lower()[:120]:
            raise SystemExit(f"NO RESULT {i} {cond} {rep}: {str(fin)[:400]} {r.stderr[-400:]}")
        raw = sh("docker", "exec", "-w", wd, box, "bash", "-c", TAKE).stdout
        open(f"{out}/patch.diff", "w").write(raw)
    finally:
        sh("docker", "rm", "-f", box)
    b = time.time(); mine = own_changes(t, raw); ok, why = score(t, mine); u = fin.get("usage", {})
    bare = without_test_edits(t, mine)
    ok2 = ok or (bare != mine and score(t, bare)[0])  # secondary: the agent's own tests may collide with the hidden ones
    res = {"instance": i, "cond": cond, "rep": rep, "resolved": ok, "resolved_bare": ok2, "why": why[-500:], "steps": sum(1 for e in ev if e.get("type") == "assistant" for c in e["message"]["content"] if c.get("type") == "tool_use"),
           "in": u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0) + u.get("cache_creation_input_tokens", 0), "out": u.get("output_tokens", 0), "usd_equivalent": fin.get("total_cost_usd"), "agent_s": round(b - a), "score_s": round(time.time() - b)}
    json.dump(res, open(f"{out}/result.json", "w"), indent=1)
    return res

def report(ts, conds):
    R = {(t["instance_id"], c): [json.load(open(p)) for k in range(20) if os.path.exists(p := f"{ROOT}/runs/continue-{MODEL}/{c}/{t['instance_id']}/{k}/result.json")] for t in ts for c in conds}
    ids = [t["instance_id"] for t in ts if all(R[t["instance_id"], c] for c in conds)]
    mean = lambda v: sum(v) / len(v)
    if not ids: return print("no results yet")
    print(len(ids), "targets;", {c: sum(len(R[i, c]) for i in ids) for c in conds}, "runs")
    for m, f in (("resolved %", lambda r: 100.0 * r["resolved"]), ("without own tests %", lambda r: 100.0 * r.get("resolved_bare", r["resolved"])), ("steps", lambda r: r["steps"]), ("output tokens", lambda r: r["out"]), ("input tokens", lambda r: r["in"]), ("agent seconds", lambda r: r["agent_s"])):
        x = {c: [mean([f(r) for r in R[i, c]]) for i in ids] for c in conds}
        for c in conds:
            line = f"{m:<20}{c:<8}{mean(x[c]):12.1f}"
            for ref in [r for r in ("off", "handoff") if r in conds and conds.index(r) < conds.index(c)]:
                d = [p - q for p, q in zip(x[c], x[ref])]; g = random.Random(1)
                b = sorted(mean([d[g.randrange(len(d))] for _ in d]) for _ in range(10000))
                line += f"   vs {ref} {mean(d):+.1f} [{b[250]:+.1f}, {b[9750]:+.1f}]" + ("" if "%" in m else f" {mean(d) / mean(x[ref]):+.0%}")
            print(line)
    for i in ids: print(f"  {i:<42}" + "  ".join(f"{c} {mean([r['resolved'] for r in R[i, c]]):.2f}/{mean([r['steps'] for r in R[i, c]]):.1f}" for c in conds))

if __name__ == "__main__":
    a = argparse.ArgumentParser(); a.add_argument("what"); a.add_argument("--set", default="dev"); a.add_argument("--reps", type=int, default=3); a.add_argument("--jobs", type=int, default=3); a.add_argument("--conds", default="off,handoff,desk"); a = a.parse_args()
    ts, conds = chosen(a.set), a.conds.split(",")
    if a.what == "list": [print(t["instance_id"], first_half(t["instance_id"])[1]) for t in ts]
    elif a.what == "prepare":
        with cf.ThreadPoolExecutor(a.jobs) as ex:
            for r in ex.map(prepare, ts): print(json.dumps(r), flush=True)
    elif a.what == "report": report(ts, conds)
    elif a.what == "run":
        jobs = []
        for rep in range(a.reps):
            block = [(t, c, rep) for t in ts for c in conds]; random.Random(rep).shuffle(block); jobs += block
        stop, turn = threading.Event(), threading.Lock()
        def one(j):
            if stop.is_set(): return
            if not os.path.exists(f"{ROOT}/runs/continue-{MODEL}/{j[1]}/{j[0]['instance_id']}/{j[2]}/result.json"):
                with turn:
                    while (w := quiet()) and not stop.is_set(): time.sleep(w)
            try:
                r = run(*j); print(json.dumps({k: r[k] for k in ("instance", "cond", "rep", "resolved", "steps", "in", "out", "agent_s")}), flush=True)
            except BaseException as e:
                stop.set(); print("STOPPED:", str(e)[:600], flush=True)
        with cf.ThreadPoolExecutor(a.jobs) as ex: list(ex.map(one, jobs))
        report(ts, conds)
