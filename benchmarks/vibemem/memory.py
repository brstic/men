"""Build one memory store per target from its history only, and write what each condition adds to the request.
  v2  = the memories an LLM extracts from past sessions, by hybrid search (recipes, paths, validity checks off)
  v3  = the same store with everything on
Nothing about the target itself (patch, hidden tests, test names) is ever given to the store."""
import json, os, shutil, sys, time
from common import *
from episodes import episode

MEN = os.environ.get("VMB_MEN", "/Volumes/WORK/MEN/engine/target/quick/men")

def build(t, llm=True):
    i = t["instance_id"]
    base = f"{ROOT}/stores/{i}"
    repo, home = f"{base}/repo", f"{base}/home"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("MEN_", "CLAUDECODE", "CLAUDE_CODE"))}
    env.update(MEN_HOME=home, MEN_VAULT_KEYSTORE="off", MEN_NO_BACKGROUND="1")
    men = lambda *a, **k: sh(MEN, *a, cwd=repo, env=dict(env, **k), timeout=1800)
    info = {"instance": i}
    if not os.path.exists(f"{base}/ready"):
        shutil.rmtree(base, ignore_errors=True)
        os.makedirs(repo)
        # the repository as the agent will see it
        box = f"src-{os.getpid()}-{i}"
        c = sh("docker", "run", "--name", box, "--platform", "linux/amd64", "--network", "none", "-w", workdir(t), t["image_name"], "bash", "-c", "git archive --format=tar -o /tmp/src.tar HEAD")
        r = sh("docker", "cp", f"{box}:/tmp/src.tar", f"{base}/src.tar")
        sh("docker", "rm", "-f", box)
        if c.returncode or r.returncode:
            raise SystemExit(f"{i}: {c.stderr[-300:]} {r.stderr[-300:]}")
        sh("tar", "xf", f"{base}/src.tar", "-C", repo)
        os.unlink(f"{base}/src.tar")
        for a in (["init", "-q"], ["add", "-A"], ["-c", "user.name=bench", "-c", "user.email=bench@localhost", "commit", "-qm", "base"]):
            sh("git", *a, cwd=repo)
        with open(f"{base}/episodes.jsonl", "w") as f:
            for h in t["history"]:
                f.write(json.dumps(episode(h)) + "\n")
        r = men("init", "--no-integrate")
        if r.returncode:
            raise SystemExit(f"{i} init: {r.stderr[-400:]}")
        r = men("import-episodes", f"{base}/episodes.jsonl")
        if r.returncode:
            raise SystemExit(f"{i} import: {r.stderr[-400:]}")
        info["import"] = json.loads(r.stdout)
        open(f"{base}/ready", "w").write("")
    if llm and (not os.path.exists(f"{base}/llm") or open(f"{base}/llm").read().strip() in ("", "[]")):
        r = men("consolidate", "--recent", "50", "--json")
        info["llm"] = (r.stdout + r.stderr)[-600:]
        if r.returncode == 0:
            open(f"{base}/llm", "w").write(r.stdout)
    sh("sqlite3", f"{home}/men.db", "DELETE FROM meta WHERE k LIKE 'habits:%'")  # counted again with this build
    men("drain", "--scan")
    men("vectors", "build")
    for cond, off in (("v2", "habits,recipes,paths,validity"), ("v3", "")):
        r = men("preview", t["problem_statement"], MEN_FEATURES_OFF=off)
        if r.returncode:
            raise SystemExit(f"{i} preview: {r.stderr[-400:]}")
        os.makedirs(f"{ROOT}/memory/{cond}", exist_ok=True)
        open(f"{ROOT}/memory/{cond}/{i}.txt", "w").write(r.stdout)
        info[cond] = len(r.stdout)
    return info

if __name__ == "__main__":
    only = set(a for a in sys.argv[1:] if not a.startswith("-"))
    import concurrent.futures as cf
    ts = [t for t in targets() if not only or t["instance_id"] in only]
    def one(t):
        a = time.time()
        return dict(build(t, "--no-llm" not in sys.argv), seconds=round(time.time() - a))
    with cf.ThreadPoolExecutor(4) as ex:
        for r in ex.map(one, ts):
            r["llm"] = str(r.get("llm", ""))[-60:]
            print(json.dumps(r), flush=True)
